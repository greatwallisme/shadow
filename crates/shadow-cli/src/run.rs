//! One-shot headless mode (contract 009): `shadow run "<prompt>" [--json]`.

use std::io::Read as _;
use std::process::ExitCode;
use std::str::FromStr as _;
use std::sync::Arc;

use serde::Deserialize;
use shadow_config::CredentialSource;
use shadow_core::agent::{AgentLoop, ScriptedProvider};
use shadow_core::builtin::builtin_registry;
use shadow_core::toolkit::ToolContext;
use shadow_protocol::{Event, EventKind};
use shadow_provider::anthropic::{AnthropicConfig, AnthropicProvider};
use shadow_provider::credential::{CredentialError, CredentialResolver, Secret};
use shadow_provider::deepseek::{DeepSeekConfig, DeepSeekProvider};
use shadow_provider::openai::{EffortLevel, OpenAIProvider, OpenAIProviderConfig};
use shadow_provider::{Provider, ProviderChunk};
use zeroize::Zeroizing;

use crate::{err_out, out};

/// A chunk recorded in a transcript fixture.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FixtureChunk {
    Text {
        text: String,
    },
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
}

impl From<FixtureChunk> for ProviderChunk {
    fn from(chunk: FixtureChunk) -> Self {
        match chunk {
            FixtureChunk::Text { text } => ProviderChunk::Text { text },
            FixtureChunk::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => ProviderChunk::ToolCall {
                call_id,
                tool_name,
                arguments,
            },
        }
    }
}

/// Loads a transcript fixture: a JSON array of turns, each an array of chunks.
fn load_fixture(path: &str) -> Result<Vec<Vec<ProviderChunk>>, String> {
    let data = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let turns: Vec<Vec<FixtureChunk>> = serde_json::from_str(&data).map_err(|e| e.to_string())?;
    Ok(turns
        .into_iter()
        .map(|turn| turn.into_iter().map(Into::into).collect())
        .collect())
}

/// Resolves the configured default effort level (contract 135): `None` when
/// unset (or equal to the built-in default tier), and `Err` on a value
/// [`EffortLevel`] cannot parse — a mistyped tier must fail at startup,
/// never silently degrade to the endpoint default.
pub(crate) fn resolve_effort(
    config: Option<&shadow_config::Config>,
) -> Result<Option<EffortLevel>, String> {
    let Some(value) = config.and_then(|c| c.get("effort.default")) else {
        return Ok(None);
    };
    // Type-strict (contract 139): a present-but-non-string value is the same
    // class of configuration error as a mistyped tier — startup fails, it
    // never silently degrades to the endpoint default.
    let Some(raw) = value.as_str() else {
        return Err(format!(
            "invalid `effort.default`: expected a string, got `{value}`"
        ));
    };
    let level = raw
        .parse::<EffortLevel>()
        .map_err(|e| format!("invalid `effort.default`: {e}"))?;
    // The built-in default layer always carries `[effort] default = "medium"`,
    // so the merged value cannot distinguish "unset" from "explicitly
    // medium" — and it does not need to: every adapter treats Medium exactly
    // like unset (OpenAI omits the default tier from the wire, Anthropic maps
    // both to the same budget, DeepSeek's server default is high and medium
    // maps to high). The default tier therefore resolves to `None` and
    // pre-wiring request bytes stay stable.
    if level == EffortLevel::default() {
        Ok(None)
    } else {
        Ok(Some(level))
    }
}

/// Builds the provider under an explicit startup profile (contract 207): the
/// OS-keyring leg of the credential chain is retired entirely (review
/// 2026-09-25 PR-1 — a configured keyring source is an assembly error in
/// both profiles), and the Minimal profile reports a missing credential at
/// assembly instead of deferring it to request time. All four entry points
/// (run / interactive / serve / rpc) take the explicit-profile form.
pub(crate) fn build_provider_for_profile(
    fixture: Option<&str>,
    config: Option<&shadow_config::Config>,
    debug_sink: Option<shadow_provider::DebugSink>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<Arc<dyn Provider>, String> {
    // Effort validation precedes the fixture short-circuit (contract 139):
    // a mistyped tier fails at startup regardless of how the provider is
    // sourced.
    let effort = resolve_effort(config)?;
    if let Some(path) = fixture {
        let turns = load_fixture(path)?;
        // The fixture replay reports the request face too (contract 191):
        // a scripted replay is a real `Provider` implementation, and the
        // usage counts ride the recorded data rather than a live stream.
        let scripted = ScriptedProvider::new("fixture", turns);
        return Ok(Arc::new(match debug_sink {
            Some(sink) => scripted.with_debug_sink(sink),
            None => scripted,
        }));
    }
    let provider_name = config
        .and_then(shadow_config::Config::default_provider)
        .unwrap_or("deepseek")
        .to_owned();
    match provider_name.as_str() {
        "deepseek" => {
            let adapter =
                DeepSeekProvider::try_new(deepseek_config(config, effort, startup_profile)?)
                    .map_err(|e| e.to_string())?;
            Ok(Arc::new(match debug_sink {
                Some(sink) => adapter.with_debug_sink(sink),
                None => adapter,
            }))
        }
        "openai" => {
            let adapter = OpenAIProvider::try_new(openai_config(config, effort, startup_profile)?)
                .map_err(|e| e.to_string())?;
            Ok(Arc::new(match debug_sink {
                Some(sink) => adapter.with_debug_sink(sink),
                None => adapter,
            }))
        }
        "anthropic" => {
            let adapter =
                AnthropicProvider::try_new(anthropic_config(config, effort, startup_profile)?)
                    .map_err(|e| e.to_string())?;
            Ok(Arc::new(match debug_sink {
                Some(sink) => adapter.with_debug_sink(sink),
                None => adapter,
            }))
        }
        other => Err(format!("unknown provider `{other}`")),
    }
}

/// Whether the resolved provider accepts image input (contract 181): the
/// single projection the assembly face hands the tool layer — read from
/// `input_modalities`, never a vendor name.
pub(crate) fn accepts_images(capability: &shadow_provider::ProviderCapability) -> bool {
    capability
        .input_modalities
        .contains(&shadow_provider::capability::InputModality::Image)
}

/// Reads the optional `[provider.<active>] accept_images` override
/// (contract 181): `None` keeps the provider capability's default; a
/// non-boolean value is a classified startup error, never silently unset.
pub(crate) fn accept_images_override(
    config: Option<&shadow_config::Config>,
) -> Result<Option<bool>, String> {
    let Some(config) = config else {
        return Ok(None);
    };
    let active = config.default_provider().unwrap_or("deepseek");
    match config.get(&format!("provider.{active}.accept_images")) {
        None => Ok(None),
        Some(toml::Value::Boolean(flag)) => Ok(Some(*flag)),
        Some(other) => Err(format!(
            "provider.{active}.accept_images must be a boolean, got `{other}`"
        )),
    }
}

/// The resolved image-acceptance bit (contract 181): the provider
/// capability default overridden by `[provider.<active>] accept_images`.
/// Errors fail startup at the entry points (type-strict discipline).
pub(crate) fn resolve_accepts_images(
    capability: &shadow_provider::ProviderCapability,
    config: Option<&shadow_config::Config>,
) -> Result<bool, String> {
    let default = accepts_images(capability);
    Ok(accept_images_override(config)?.unwrap_or(default))
}

/// The configured `provider.<name>.base_url` override. Every adapter keeps
/// its official endpoint as the built-in default; this key exists for
/// self-hosted gateways and compatible proxies (contracts 004/021/028).
fn provider_base_url(config: Option<&shadow_config::Config>, name: &str) -> Option<String> {
    config
        .and_then(|c| c.get_str(&format!("provider.{name}.base_url")))
        .map(str::to_owned)
}

/// Applies the client-identity pair (REQ-SHADOW-050) to one adapter config.
/// The keys live at the TOP-LEVEL `[provider]` table — identity is a property
/// of the client, not of a vendor — so one configuration covers whichever
/// adapter `provider.default` selects. A parse error fails startup instead of
/// silently sending nothing.
fn apply_provider_identity<T>(
    config: Option<&shadow_config::Config>,
    target: &mut T,
    set: impl FnOnce(&mut T, Option<String>, Option<String>),
) -> Result<(), String> {
    let identity = shadow_config::provider_identity(config)?;
    set(target, identity.user_agent, identity.session_header);
    Ok(())
}

/// Builds the DeepSeek adapter config: model, effort, credential, the
/// optional `provider.deepseek.base_url` endpoint override, and the
/// `provider.deepseek.max_retries` dispatch retry count.
fn deepseek_config(
    config: Option<&shadow_config::Config>,
    effort: Option<EffortLevel>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<DeepSeekConfig, String> {
    let mut cfg = DeepSeekConfig::new(
        config
            .and_then(|c| c.provider_model("deepseek"))
            .unwrap_or("deepseek-v4-flash")
            .to_owned(),
    );
    cfg.effort = effort;
    if let Some(url) = provider_base_url(config, "deepseek") {
        cfg.base_url = url;
    }
    if let Some(key) = resolve_provider_key_for_profile(config, "deepseek", startup_profile)? {
        cfg.api_key = Some(key);
    }
    cfg.max_retries = shadow_config::provider_max_retries(config, "deepseek")?;
    cfg.proxy = shadow_protocol::proxy::active_plan();
    apply_provider_identity(config, &mut cfg, |cfg, user_agent, session_header| {
        cfg.user_agent = user_agent;
        cfg.session_header = session_header;
    })?;
    Ok(cfg)
}

/// Builds the OpenAI-compatible adapter config: model, effort, credential,
/// the optional `provider.openai.base_url` endpoint override, and the
/// `provider.openai.max_retries` dispatch retry count.
fn openai_config(
    config: Option<&shadow_config::Config>,
    effort: Option<EffortLevel>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<OpenAIProviderConfig, String> {
    let mut cfg = OpenAIProviderConfig::new(
        config
            .and_then(|c| c.provider_model("openai"))
            .unwrap_or("gpt-4o-mini")
            .to_owned(),
    );
    // An unset effort maps to the builder default (`Medium`), which
    // the adapter omits from the wire — identical request bytes to
    // the pre-wiring behavior (contract 135).
    cfg.effort = effort.unwrap_or_default();
    if let Some(url) = provider_base_url(config, "openai") {
        cfg.base_url = url;
    }
    if let Some(key) = resolve_provider_key_for_profile(config, "openai", startup_profile)? {
        cfg.api_key = Some(key);
    }
    cfg.max_retries = shadow_config::provider_max_retries(config, "openai")?;
    cfg.proxy = shadow_protocol::proxy::active_plan();
    apply_provider_identity(config, &mut cfg, |cfg, user_agent, session_header| {
        cfg.user_agent = user_agent;
        cfg.session_header = session_header;
    })?;
    Ok(cfg)
}

/// Builds the Anthropic adapter config: model, effort, credential, the
/// optional `provider.anthropic.base_url` endpoint override, and the
/// `provider.anthropic.max_retries` dispatch retry count.
fn anthropic_config(
    config: Option<&shadow_config::Config>,
    effort: Option<EffortLevel>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<AnthropicConfig, String> {
    let mut cfg = AnthropicConfig::new(
        config
            .and_then(|c| c.provider_model("anthropic"))
            .unwrap_or("claude-sonnet-5")
            .to_owned(),
    );
    cfg.effort = effort;
    if let Some(url) = provider_base_url(config, "anthropic") {
        cfg.base_url = url;
    }
    if let Some(key) = resolve_provider_key_for_profile(config, "anthropic", startup_profile)? {
        cfg.api_key = Some(key);
    }
    cfg.max_retries = shadow_config::provider_max_retries(config, "anthropic")?;
    cfg.proxy = shadow_protocol::proxy::active_plan();
    apply_provider_identity(config, &mut cfg, |cfg, user_agent, session_header| {
        cfg.user_agent = user_agent;
        cfg.session_header = session_header;
    })?;
    Ok(cfg)
}

/// Resolves a provider key: config inline/env first, then the documented
/// env → auth file chain delegated to [`CredentialResolver`].
///
/// Returns `None` when no source holds a key (the provider then fails at
/// request time), and `Err` when a configured source is misconfigured so the
/// problem surfaces at startup instead of as a confusing per-request auth
/// error. The CLI never reimplements the resolution precedence (contract 036).
/// `doctor` uses the same chain so its credential report matches execution
/// (contract 048).
pub(crate) fn resolve_provider_key(
    config: Option<&shadow_config::Config>,
    provider_name: &str,
) -> Result<Option<Secret>, String> {
    resolve_provider_key_for_profile(config, provider_name, shadow_protocol::StartupProfile::Full)
}

/// [`resolve_provider_key`] under an explicit startup profile (contract 207):
/// the env / auth-file / config-key chain is untouched; a configured keyring
/// source errors in both profiles (review 2026-09-25 PR-1 — the leg is
/// retired), and a missing credential fails the Minimal assembly with the
/// explicit startup error instead of silently deferring to a per-request
/// auth failure (the same classified-startup discipline as contract 048).
pub(crate) fn resolve_provider_key_for_profile(
    config: Option<&shadow_config::Config>,
    provider_name: &str,
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<Option<Secret>, String> {
    match config.map(|c| c.credential_source(provider_name)) {
        Some(CredentialSource::EnvVar(name)) => {
            // `api_key_env` names the exact variable to use: an unset value is
            // a configuration error, never a silent fallback to the
            // conventional `<PROVIDER>_API_KEY` env var (contract 048).
            match config.map(|c| c.api_key(provider_name)) {
                Some(Ok(Some(key))) => Ok(Some(Secret::new(key))),
                Some(Ok(None)) => Err(format!(
                    "provider `{provider_name}` configures api_key_env `{name}` but the variable is unset"
                )),
                Some(Err(e)) => Err(format!(
                    "credential resolution failed for `{provider_name}`: {e}"
                )),
                None => Ok(None),
            }
        }
        Some(CredentialSource::Vault(_)) => {
            // The vault channel resolves through the installed source; the
            // classified error carries the reference text (REQ-SHADOW-040).
            let Some(config) = config else {
                return Ok(None);
            };
            let resolved = config
                .api_key(provider_name)
                .map_err(|e| format!("credential resolution failed for `{provider_name}`: {e}"))?;
            match resolved {
                Some(key) => Ok(Some(Secret::new(key))),
                None => Ok(None),
            }
        }
        Some(CredentialSource::Inline(key)) => Ok(Some(Secret::new(key))),
        Some(CredentialSource::File(path)) => {
            let auth_file = Some(std::path::PathBuf::from(path));
            let resolver = CredentialResolver::new(provider_env_var(provider_name), auth_file);
            match resolver.resolve() {
                Ok(secret) => Ok(Some(secret)),
                Err(CredentialError::NotFound { .. }) => Ok(None),
                Err(e) => Err(format!(
                    "credential resolution failed for `{provider_name}`: {e}"
                )),
            }
        }
        Some(CredentialSource::Keyring(_)) => {
            // The OS-keyring credential source is retired (review 2026-09-25
            // PR-1: the resolver's keyring slot had no production install
            // point). A configured `keyring` source is an explicit assembly
            // error in BOTH profiles — never a silent env fallback that would
            // mask the stale configuration. The wording names the retirement
            // itself (F-13): no build provides the source, so "this build"
            // would send the user hunting for a build variant that cannot
            // exist.
            let _ = startup_profile;
            Err(format!(
                "provider `{provider_name}` configures credential source `keyring`; the OS \
                 keyring credential source is retired (no build provides it) — set an env var \
                 or `auth_file` instead"
            ))
        }
        None | Some(CredentialSource::None) => {
            // No credential configured: fall back to the conventional env var.
            let resolver = CredentialResolver::new(provider_env_var(provider_name), None);
            match resolver.resolve() {
                Ok(secret) => Ok(Some(secret)),
                Err(CredentialError::NotFound { .. }) => {
                    if startup_profile.is_minimal() {
                        // Contract 207: the Minimal profile reports the
                        // missing credential explicitly at assembly instead
                        // of deferring to a per-request auth failure. (The
                        // OS-keyring leg this message used to name was
                        // retired — review 2026-09-25 PR-1.)
                        Err(format!(
                            "no credential for `{provider_name}` (env {}, auth file or config \
                             key); the minimal profile reports the missing credential at startup",
                            provider_env_var(provider_name)
                        ))
                    } else {
                        Ok(None)
                    }
                }
                Err(e) => Err(format!(
                    "credential resolution failed for `{provider_name}`: {e}"
                )),
            }
        }
    }
}

/// The conventional `*_API_KEY` environment variable for a provider name.
fn provider_env_var(provider_name: &str) -> String {
    format!("{}_API_KEY", provider_name.to_uppercase())
}

/// The `<project>/.shadow` session store.
pub(crate) fn session_store() -> shadow_rollout::SessionStore {
    let root = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(".shadow");
    shadow_rollout::SessionStore::new(root)
}

/// The store with the session's debug sink installed (REQ-SHADOW-DEBUG):
/// persistence reports one row per append batch through the SAME sink every
/// other channel uses.
pub(crate) fn session_store_with_debug(
    sink: shadow_debug::SinkHandle,
) -> shadow_rollout::SessionStore {
    session_store().with_debug_sink(sink)
}

/// Resolves the serve audit switch in ONE pass (contract 165): the
/// `[serve] audit_enabled` switch (default on — remote access is the
/// audit-compliance scenario). The trail itself lives INSIDE the audited
/// project (`<project_root>/.shadow/audit/`, user decision 2026-09-01), so
/// there is no base directory to resolve anymore. `Err` is a classified
/// startup failure (review fix, contract 139 discipline): a mistyped switch
/// value must fail the serve assembly, never silently downgrade the
/// default-on compliance face.
pub(crate) fn resolve_serve_audit_enabled(
    config: Option<&shadow_config::Config>,
) -> Result<bool, String> {
    shadow_config::serve_audit_enabled_from_config(config)
}

/// The audit export format selector (HLD §2.4): the `jsonl` record
/// projection (the contract 165 face, the default) or the `csv` summary.
///
/// NOT [`shadow_rollout::ExportFormat`]: the two share variant names, but
/// the `Jsonl` payloads differ — this face serializes shadow-audit records
/// under a header line, rollout's serializes redacted raw events. Only the
/// `Csv` arm delegates to rollout's serializer; never map the enums
/// wholesale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuditExportFormat {
    /// One shadow-audit record per line under the single-source header line.
    Jsonl,
    /// The rollout event-projection summary: `seq,type,turn_id` per audited
    /// event, payload-free.
    Csv,
}

impl AuditExportFormat {
    /// Parses the `--format` spelling. The flag's absence is the `jsonl`
    /// default; anything outside the `jsonl|csv` vocabulary is a loud
    /// per-face error naming the valid values.
    pub(crate) fn parse(value: Option<&str>) -> Result<Self, String> {
        match value {
            None | Some("jsonl") => Ok(Self::Jsonl),
            Some("csv") => Ok(Self::Csv),
            Some(other) => Err(format!(
                "unknown audit export format `{other}`; expected jsonl or csv"
            )),
        }
    }

    /// The default export file extension for this format.
    #[must_use]
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Jsonl => "jsonl",
            Self::Csv => "csv",
        }
    }
}

/// Builds one audit export for a stored session (contract 165, export
/// entry point). Both formats ride the SAME `load`-scoped read (one session
/// file, not the resumed chain) so a typo'd id and the file scope behave
/// identically across formats; only the projection differs — `jsonl` keeps
/// the shadow-audit record projection with the single-source header line
/// first (review fix: one line-assembly face in the audit crate, every line
/// newline-terminated — the same byte shape the serve entry's `writeln!`
/// produces), `csv` rides the rollout `export_projection` summary. Returns
/// `Err` when the session does not exist (the message lists the available
/// sessions so a typo is diagnosable, and the caller writes no file).
pub(crate) fn audit_export_bytes(
    session_id: &str,
    format: AuditExportFormat,
) -> Result<Vec<u8>, String> {
    let store = session_store();
    let loaded = store.load(session_id).map_err(|e| match e {
        shadow_rollout::SessionError::NotFound { .. } => {
            format!(
                "session {session_id} not found; available sessions: {}",
                store.session_ids().join(", ")
            )
        }
        other => other.to_string(),
    })?;
    Ok(match format {
        AuditExportFormat::Jsonl => {
            let mut bytes =
                shadow_audit::AuditLog::header_line(session_id, chrono::Utc::now()).into_bytes();
            bytes.push(b'\n');
            bytes.extend(
                shadow_audit::AuditLog::export_bytes(&loaded.events)
                    .map_err(|e| format!("audit record serialize failed: {e}"))?,
            );
            bytes
        }
        AuditExportFormat::Csv => {
            shadow_rollout::export_projection(&loaded.events, shadow_rollout::ExportFormat::Csv)
                .into_bytes()
        }
    })
}

/// The default audit export file for a stored session (contract 165 review
/// fix): `<cwd>/.shadow/audit/` next to the session store — derived from
/// the SAME store root resolution `session_store` owns, never re-derived.
/// The caller appends `<session_id>.<format extension>`.
pub(crate) fn default_audit_export_dir() -> std::path::PathBuf {
    session_store().root().join("audit")
}

/// A session loaded by the seeding path: the events read from disk ride along
/// so callers that also render the history reuse the SAME read instead of
/// resuming the session a second time (contract 070).
#[derive(Debug)]
pub(crate) struct LoadedSession {
    /// The events in JSONL order, exactly as `store.resume` produced them.
    pub events: Vec<Event>,
    /// The highest turn number already in the session.
    pub last_turn: usize,
    /// The session header's startup profile (contract 205) — the resume-time
    /// single source: the runtime folds to THIS, never to the launch flag.
    pub startup_profile: shadow_protocol::StartupProfile,
}

/// Seeds the agent conversation from a resumed session's full message history
/// (user prompts, assistant text, tool calls and tool results, in JSONL order)
/// so the continuation turn's wire prefix matches the original byte-for-byte
/// and the prompt cache can hit (contract 036). The loaded events are returned
/// so the interactive render side reuses the same single read (contract 070).
pub(crate) fn seed_from_session(
    agent: &mut AgentLoop,
    session_id: &str,
) -> Result<LoadedSession, String> {
    seed_from_store(agent, session_id, &session_store())
}

/// The store-parameterized seeding path, so tests drive resume against a
/// temp store without touching the process cwd.
pub(crate) fn seed_from_store(
    agent: &mut AgentLoop,
    session_id: &str,
    store: &shadow_rollout::SessionStore,
) -> Result<LoadedSession, String> {
    let loaded = store.resume(session_id).map_err(|e| e.to_string())?;
    let last_turn = loaded
        .events
        .iter()
        .map(|event| turn_number(&event.turn_id))
        .max()
        .unwrap_or(0);
    let (restored, origin_seqs) = reconstruct_messages_stamped(&loaded.events);
    agent.restore_messages(restored);
    // The provider metering anchor (contract 181 revision): the resumed loop
    // must price the covered prefix the way the provider did, not with the
    // local estimator that under-reports it (measured: 942,952 local against
    // 995,510 upstream on session `01a19636`). The covered face is the leading
    // run of messages the LAST usage report priced — its origin `seq` at or
    // below the report's, which errs toward counting the priced reply as
    // covered (and is therefore conservative).
    //
    // A session compacted after its last report has a REPLACED store, so the
    // seq arithmetic no longer indexes what the report saw: no anchor then.
    if let Some((hit, miss, completion, usage_seq)) = last_uncompacted_usage(&loaded.events) {
        let covered_len = origin_seqs.iter().filter(|seq| **seq <= usage_seq).count();
        agent.restore_usage_anchor(hit, miss, completion, covered_len);
    }
    // Contract 232: the additional working-directory set restores from the
    // LAST `workspace_dirs_changed` snapshot — the resume-time single
    // truth. The trust-dependent instruction-layer recomposition belongs
    // to the CALLER (each resume face carries its own project_trusted
    // stance); this face restores the pure state only (slot replace, the
    // 2026-10-03 review F-1 semantics — the same shared helper the other
    // resume faces run, F-15) and surfaces every dropped root as a warning
    // line (F-6 — the boundary reads the slot, F-8).
    let warnings = crate::add_dir::restore_additional_dirs_ctx(
        agent.tool_context(),
        &loaded.events,
        false,
        false,
    );
    for line in &warnings {
        err_out(format!("shadow: warning: {line}"));
    }
    // Re-seed the lazy dedup set from the persisted injection events
    // (contract 172 review fix F3): the reminders replay above, and their
    // paths must re-enter the non-evicting set so the resumed session never
    // re-injects one.
    agent.seed_lazy_injected_from_events(&loaded.events);
    // Rebuild the cache-diagnostics window from the SAME single read
    // (contract 190): the gate is the session's ORIGINAL on-disk version —
    // the migrated in-memory header always reads current and can never
    // serve as the vintage check. The threshold lives at the wire-schema
    // authority (`shadow_protocol::SESSION_VERSION_TURN_USAGE_DIAGNOSTICS`),
    // whose doc records the accepted residual: a straddling session
    // (pre-v13 header, v13-binary tail rows) keeps its vintage and rebuilds
    // an empty window.
    if loaded.raw_version >= shadow_protocol::SESSION_VERSION_TURN_USAGE_DIAGNOSTICS {
        agent.restore_cache_diagnostics(&loaded.events);
    }
    // Contract 193: the checkpoint engine's tracked state rebuilds from the
    // SAME single read (tracking = the union of the session's checkpoint
    // lines) — every resume path funnels through this seeding, so a
    // resumed or forked session keeps its rewind coverage. A pre-v15 file
    // is the exception: its schema never defines the checkpoint kind, so
    // appends would be silently omitted by the persistence downgrade
    // discipline — the engine stands down for that session instead of
    // writing backups no line will ever index (a fork child, a fresh
    // current-version file, stands it back up).
    if let Some(engine) = agent.tool_context().file_history().cloned() {
        let checkpointable = loaded.raw_version >= shadow_protocol::SESSION_VERSION_FILE_CHECKPOINT;
        engine.set_enabled(checkpointable);
        // Unconditional rebuild: the adopt clears whatever a previously
        // active session left, and a pre-v15 stream carries no checkpoint
        // lines to fold (the load gate already omitted them), so the state
        // lands empty for a stood-down session.
        engine.adopt_stream(&loaded.events);
    }
    Ok(LoadedSession {
        events: loaded.events,
        last_turn,
        startup_profile: loaded.header.startup_profile,
    })
}

/// Reconstructs the conversation's [`shadow_provider::ChatMessage`] sequence
/// from a session's events, in JSONL order (contract 036).
///
/// Within one turn every phase except the final one carries tool calls, so a
/// run of text deltas followed by tool calls belongs to the same assistant
/// message (the announcement text plus the invocations); a tool result closes
/// that segment and produces the `tool` message. A trailing run of text
/// deltas is the pure-text final phase. The reconstruction therefore
/// reproduces the exact wire messages the original run pushed.
///
/// A whole-turn timeout can leave a dangling `ToolCall` event with no
/// matching `ToolResult` in the persisted session. A naive reconstruction
/// would freeze an `assistant_tool_calls` message whose calls are never
/// answered — every continuation request would then carry unpaired tool calls
/// and the provider would reject the session permanently (contract 064). The
/// dangling calls are therefore dropped at the message layer: only calls the
/// session actually resolved enter an assistant message, a dangling segment
/// with text keeps its text with the calls cleared, and the persisted events
/// themselves are never rewritten.
/// The set of call ids the session actually resolved, collected up front so
/// every flush filters against the final resolution state (a later result
/// still counts for an earlier pending call).
fn resolved_call_ids(events: &[Event]) -> std::collections::HashSet<String> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect()
}

/// The reconstruction accumulator (contract 036): the buffers every event
/// arm folds into travel as ONE bundle — a user-role insertion point always
/// flushes the pending assistant segment first, and grouping the fields
/// keeps that contract visible at each call site.
struct ReconState {
    messages: Vec<shadow_provider::ChatMessage>,
    /// Parallel rollout-seq stamps (contract 199): `seqs[i]` is the seq of
    /// the event that produced `messages[i]` — the pivot identity a partial
    /// compaction survives resume with.
    seqs: Vec<u64>,
    /// The seq of the event currently being folded; every push stamps it.
    current_seq: u64,
    assistant_text: String,
    tool_calls: Vec<shadow_provider::ToolCall>,
    has_assistant: bool,
    has_tools: bool,
    reasoning: String,
    resolved: std::collections::HashSet<String>,
    /// Injected-reminder bodies deferred while a tool run is open (the
    /// contract-225 tail-injection discipline — see
    /// [`ReconState::push_injected_user_deferred`]).
    deferred_reminders: Vec<String>,
}

impl ReconState {
    /// Appends one message with its producing event's seq stamp (contract
    /// 199): the single push point for the whole reconstruction, so the
    /// parallel stamp vec can never drift from the message vec.
    fn push_stamped(&mut self, message: shadow_provider::ChatMessage) {
        self.messages.push(message);
        self.seqs.push(self.current_seq);
    }

    /// The verbatim-replay face shared by EVERY `*Injected` channel (review
    /// round D1): the live turn's provider prefix already contained this
    /// user message, so resume must reproduce it byte-for-byte. The
    /// structural guard test `test_resume_replays_every_injected_channel`
    /// fails for any future injected variant that bypasses this face.
    fn push_injected_user(&mut self, content: &str) {
        self.flush_pending_assistant();
        self.push_stamped(shadow_provider::ChatMessage::text("user", content));
    }

    /// Lands one injected-reminder family body (172/174/184/160/204/180 plus
    /// the 225 change notice). Inside an OPEN tool run the push defers: a
    /// user message between the assistant's tool_calls and their tool
    /// messages splits the contract-064 adjacency and the provider rejects
    /// the resumed prefix outright (the 2026-10-04 upstream 400). The live
    /// turn never produced that wire shape — the tail injection assembles at
    /// the next request boundary, after the run's results — so the deferred
    /// flush both restores the pairing and keeps the rebuilt prefix inside
    /// the shapes the provider already accepted.
    fn push_injected_user_deferred(&mut self, content: &str) {
        // The run stays open past a mid-batch flush when the flushed
        // assistant announced calls whose results have not all landed
        // (contract 064 批2修订, third-party review N1): a feedback record
        // recorded between two ToolResult events replayed here as a user
        // message BETWEEN two tool messages, cutting the assistant's
        // remaining calls behind the pairing invariant's adjacency. The
        // pending-segment emptiness alone misses that shape — after the
        // flush the segment IS empty while the run is still mid-flight.
        if self.tool_calls.is_empty() && !self.tool_run_results_pending() {
            self.push_injected_user(content);
        } else {
            self.deferred_reminders.push(content.to_owned());
        }
    }

    /// True when the last flushed assistant message announced calls that
    /// still lack their tool messages (the mid-batch flush face of an open
    /// tool run).
    fn tool_run_results_pending(&self) -> bool {
        let Some(last) = self
            .messages
            .iter()
            .rev()
            .find(|m| m.tool_calls.as_ref().is_some_and(|c| !c.is_empty()))
        else {
            return false;
        };
        // Everything between that assistant message and the end of the
        // rebuilt history so far must be consecutive tool messages; a gap
        // (a non-tool message, or an announced id with no tool message
        // after the flush) means the run's results are still landing.
        let calls: std::collections::HashSet<&str> = last
            .tool_calls
            .as_ref()
            .expect("checked by caller find")
            .iter()
            .map(|call| call.id.as_str())
            .collect();
        let mut answered: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for message in self.messages.iter().rev() {
            if message.role == "tool" {
                if let Some(id) = message.tool_call_id.as_deref() {
                    answered.insert(id);
                }
                continue;
            }
            if std::ptr::eq(message, last) {
                break;
            }
            return false;
        }
        calls.iter().any(|id| !answered.contains(id))
    }

    /// Surfaces the reminders a closed tool run deferred (tail user
    /// messages, the live assembly order).
    fn drain_deferred_reminders(&mut self) {
        for body in std::mem::take(&mut self.deferred_reminders) {
            self.push_injected_user(&body);
        }
    }

    /// The `from`-mode compaction transform (contract 199): the pending
    /// segment flushes first, messages stamped ≤ pivot survive verbatim,
    /// the summary marker is appended after them. `pivot_seq: None` (a
    /// malformed partial line) keeps everything — the marker still lands,
    /// so the summary is never silently lost.
    fn compaction_from(&mut self, summary: Option<&str>, pivot_seq: Option<u64>) {
        self.flush_pending_assistant();
        let mut kept_messages = Vec::new();
        let mut kept_seqs = Vec::new();
        for (message, seq) in std::mem::take(&mut self.messages)
            .into_iter()
            .zip(std::mem::take(&mut self.seqs))
        {
            if pivot_seq.is_none_or(|pivot| seq <= pivot) {
                kept_messages.push(message);
                kept_seqs.push(seq);
            }
        }
        self.messages = kept_messages;
        self.seqs = kept_seqs;
        self.clear_pending();
        if let Some(summary) = summary {
            self.push_stamped(shadow_core::compaction::summary_message(summary));
        }
    }

    /// The `up_to`-mode compaction transform (contract 199): the summary
    /// marker comes FIRST, then the messages stamped > pivot with stale
    /// summary markers stripped (an old marker in the kept tail would
    /// shadow the new summary in a reverse scan). `pivot_seq: None` keeps
    /// nothing — the malformed line degrades to the summary alone.
    fn compaction_up_to(&mut self, summary: Option<&str>, pivot_seq: Option<u64>) {
        self.flush_pending_assistant();
        let mut rebuilt_messages = Vec::new();
        let mut rebuilt_seqs = Vec::new();
        if let Some(summary) = summary {
            rebuilt_messages.push(shadow_core::compaction::summary_message(summary));
            rebuilt_seqs.push(self.current_seq);
        }
        for (message, seq) in std::mem::take(&mut self.messages)
            .into_iter()
            .zip(std::mem::take(&mut self.seqs))
        {
            if pivot_seq.is_some_and(|pivot| seq > pivot)
                && !shadow_core::compaction::is_compacted_marker(&message)
            {
                rebuilt_messages.push(message);
                rebuilt_seqs.push(seq);
            }
        }
        self.messages = rebuilt_messages;
        self.seqs = rebuilt_seqs;
        self.clear_pending();
    }

    /// Drops the pending assistant segment state without emitting it (the
    /// mode transforms already flushed).
    fn clear_pending(&mut self) {
        self.assistant_text.clear();
        self.tool_calls.clear();
        self.has_assistant = false;
        self.has_tools = false;
        self.reasoning.clear();
    }

    /// Folds one streamed payload into the pending segment: chain-of-thought
    /// in either form accumulates into the reasoning replay field (contract
    /// 137) and assistant text in either form marks the segment (empty text
    /// never does) — the protocol's dual-form single accessors (contract
    /// 155). `retained` is false for the fragments a mid-stream retry
    /// abandoned (contract 216): they never entered any provider context, so
    /// they are consumed without folding. Returns whether the event was a
    /// streamed payload the caller must not treat further.
    fn fold_streamed(&mut self, kind: &EventKind, retained: bool) -> bool {
        if let Some(text) = kind.streamed_reasoning() {
            if retained {
                self.reasoning.push_str(text);
            }
            return true;
        }
        if let Some(text) = kind.streamed_text().filter(|text| !text.is_empty()) {
            if retained {
                self.assistant_text.push_str(text);
                self.has_assistant = true;
            }
            return true;
        }
        false
    }

    /// Emits the pending assistant segment: either an `assistant_tool_calls`
    /// message (announcement text plus the RESOLVED invocations) or a plain
    /// assistant text message, matching how the loop pushed them. Calls the
    /// session never resolved are dropped here — a dangling segment with text
    /// keeps its text with the calls cleared, a content-less dangling segment
    /// is dropped entirely (contract 064).
    fn flush_pending_assistant(&mut self) {
        if !self.has_assistant && !self.has_tools {
            return;
        }
        let text = self
            .has_assistant
            .then(|| std::mem::take(&mut self.assistant_text));
        let calls: Vec<shadow_provider::ToolCall> = std::mem::take(&mut self.tool_calls)
            .into_iter()
            .filter(|call| self.resolved.contains(&call.id))
            .collect();
        let reasoning = std::mem::take(&mut self.reasoning);
        if !calls.is_empty() {
            let mut message = shadow_provider::ChatMessage::assistant_tool_calls(text, calls);
            // Mirror the live-loop attachment rule (contract 136/137): only a
            // tool-call segment carries the replay field.
            if !reasoning.is_empty() {
                message.reasoning_content = Some(reasoning);
            }
            self.push_stamped(message);
        } else if let Some(text) = text {
            self.push_stamped(shadow_provider::ChatMessage::text("assistant", text));
        }
        self.has_assistant = false;
        self.has_tools = false;
    }

    /// Folds one `BashExec` event into the reconstruction buffers (contract
    /// 141): the pending assistant segment flushes first (a user-role
    /// insertion point), then the replay message — unless the run was `!!`,
    /// whose output never enters the model context on any reconstruction
    /// path.
    fn bash_exec(
        &mut self,
        command: &str,
        output: &str,
        exit_code: Option<i32>,
        excluded: bool,
        timed_out: bool,
    ) {
        self.flush_pending_assistant();
        if !excluded {
            self.push_stamped(shadow_provider::ChatMessage::text(
                "user",
                bash_exec_replay_text(command, output, exit_code, timed_out),
            ));
        }
    }
}

pub(crate) fn reconstruct_messages(events: &[Event]) -> Vec<shadow_provider::ChatMessage> {
    reconstruct_messages_stamped(events).0
}

/// The last `turn_usage` report a resumed session can still be anchored to,
/// as `(hit, miss, completion, seq)` (contract 181 revision resume face).
///
/// `None` when the session carries no report, or when a compaction round ran
/// AFTER the last one: compaction replaces the store, so the report's covered
/// prefix no longer lines up with the messages the reconstruction installs and
/// anchoring to it would price the wrong face.
fn last_uncompacted_usage(events: &[Event]) -> Option<(u64, u64, u64, u64)> {
    let (seq, hit, miss, completion) = events.iter().rev().find_map(|event| match &event.kind {
        EventKind::TurnUsage {
            prompt_cache_hit_tokens,
            prompt_cache_miss_tokens,
            completion_tokens,
            ..
        } => Some((
            event.seq,
            *prompt_cache_hit_tokens,
            *prompt_cache_miss_tokens,
            *completion_tokens,
        )),
        _ => None,
    })?;
    let replaced_after = events
        .iter()
        .any(|event| event.seq > seq && matches!(event.kind, EventKind::Compaction { .. }));
    if replaced_after {
        return None;
    }
    Some((hit, miss, completion, seq))
}

/// The `<system-reminder>` body for one asyncrewake completion
/// (REQ-SHADOW-041): the single formatter for every consumption face —
/// the resume replay (this module), the idle wake submission and the busy
/// boundary injection (interactive) — so the model reads byte-identical
/// text whichever route delivered the completion. The tail is already
/// redacted and byte-capped at the notice edge; this face only frames it.
pub(crate) fn hook_rewake_reminder_body(
    hook: &str,
    event: &str,
    outcome: &str,
    blocking: bool,
    output: Option<&str>,
) -> String {
    let mut body = String::from(shadow_instructions::REMINDER_OPEN);
    // The sibling reminder faces separate the opener from the payload with
    // a subject line and blank line (`recalled memory:`, `hook context from
    // ..:`); the outcome vocabulary itself contains colons (`failed: exit
    // 2`), so the subject line keeps the wrap grammar unambiguous.
    body.push_str("background hook completion:\n\n");
    body.push_str("Background hook `");
    body.push_str(hook);
    body.push_str("` (");
    body.push_str(event);
    body.push_str(") finished: ");
    body.push_str(outcome);
    if blocking {
        body.push_str(" — woke the agent");
    }
    body.push('\n');
    if let Some(output) = output.filter(|tail| !tail.trim().is_empty()) {
        body.push_str("Output tail:\n");
        body.push_str(output);
        if !output.ends_with('\n') {
            body.push('\n');
        }
    }
    body.push_str(shadow_instructions::REMINDER_CLOSE);
    body
}

/// The delivered-body set for the HookRewake replay dedup (REQ-SHADOW-041
/// review fix): a body that already owns a `UserPrompt` record — the idle
/// wake face submits it through the standard prompt path, the 224 mid-turn
/// injection face persists one `UserPrompt` per body — must not be
/// re-injected by the replay face, or the resumed prefix carries it twice.
/// Empty when the session holds no completions.
fn rewake_delivered_bodies(events: &[Event]) -> std::collections::HashSet<&str> {
    if !events
        .iter()
        .any(|event| matches!(event.kind, EventKind::HookRewake { .. }))
    {
        return std::collections::HashSet::new();
    }
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::UserPrompt { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// [`reconstruct_messages`] with the parallel rollout-seq stamps (contract
/// 199): the pivot identity a partial compaction carries survives resume
/// because every rebuilt message knows the seq of the event that produced
/// it.
pub(crate) fn reconstruct_messages_stamped(
    events: &[Event],
) -> (Vec<shadow_provider::ChatMessage>, Vec<u64>) {
    let mut state = ReconState {
        messages: Vec::new(),
        seqs: Vec::new(),
        current_seq: 0,
        assistant_text: String::new(),
        tool_calls: Vec::new(),
        has_assistant: false,
        has_tools: false,
        reasoning: String::new(),
        resolved: resolved_call_ids(events),
        deferred_reminders: Vec::new(),
    };
    // Contract 216 revision: fragments a mid-stream retry abandoned never
    // entered any provider context — the folds skip them so the rebuilt
    // prefix matches the live message store (the cache-prefix law).
    let abandoned = shadow_protocol::abandoned_stream_indices(events);
    let rewake_delivered = rewake_delivered_bodies(events);
    for (event_index, event) in events.iter().enumerate() {
        state.current_seq = event.seq;
        if state.fold_streamed(&event.kind, !abandoned.contains(&event_index)) {
            continue;
        }
        match &event.kind {
            EventKind::UserPrompt { text, images, .. } => {
                state.flush_pending_assistant();
                state.drain_deferred_reminders();
                if images.is_empty() {
                    state.push_stamped(shadow_provider::ChatMessage::text("user", text));
                } else {
                    // Contract 181 revision: an uploaded-image prompt replays
                    // its parts face byte-for-byte — dropping the payloads
                    // would change prefix bytes the provider already saw
                    // (cache-prefix first law).
                    let mut parts = vec![shadow_provider::ContentPart::Text { text: text.clone() }];
                    parts.extend(
                        images
                            .iter()
                            .map(|image| shadow_provider::ContentPart::Image {
                                media_type: image.media_type.clone(),
                                data: image.data_base64.clone(),
                                width: None,
                                height: None,
                            }),
                    );
                    state.push_stamped(shadow_provider::ChatMessage::user_parts(parts));
                }
            }
            EventKind::Steer { instruction } => {
                state.push_injected_user_deferred(&format!("[system instruction] {instruction}"));
            }
            // The injected reminder family replays verbatim through the
            // protocol's single dual-side accessor (the lazy 172 / todo 174 /
            // hook 184 / recall 160 / diagnostics 204 channels plus the 180
            // stale channel): the live turn's provider prefix already carried
            // each body as a user message, so a resume that drops one changes
            // bytes the provider already saw. Routing through the accessor —
            // never a hand enumeration — is itself the drift guard: the
            // 97afaf5 review caught `MemoryStaleReminder` (a family member
            // not named `*Injected`) falling into `_ => {}` here, and the
            // accessor's own doc forbids re-enumerating the family by hand.
            kind if let Some(content) = kind.injected_reminder_text() => {
                state.push_injected_user_deferred(content);
            }
            // The asyncrewake completion record replays as the same tail
            // user message face (REQ-SHADOW-041): the live turn's provider
            // prefix carried the reminder body the host injected or
            // submitted, so a resume that drops one changes bytes the
            // provider already saw. The body is DERIVED here — the event
            // carries structured fields, the formatter is the shared
            // single source with the live injection faces. A body whose
            // own prompt record exists (see `rewake_delivered`) is NOT
            // re-injected: the `UserPrompt` arm replays it once, in its
            // live position.
            EventKind::HookRewake {
                hook,
                event,
                outcome,
                blocking,
                output,
            } => {
                let body =
                    hook_rewake_reminder_body(hook, event, outcome, *blocking, output.as_deref());
                if !rewake_delivered.contains(body.as_str()) {
                    state.push_injected_user_deferred(&body);
                }
            }
            EventKind::BashExec {
                command,
                output,
                exit_code,
                excluded,
                timed_out,
            } => state.bash_exec(command, output, *exit_code, *excluded, *timed_out),
            EventKind::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => {
                push_tool_call(&mut state.tool_calls, call_id, tool_name, arguments);
                state.has_tools = true;
            }
            EventKind::ToolResult {
                call_id, reference, ..
            } => reconstruct_tool_result(&mut state, call_id, reference),
            EventKind::Compaction { .. } => {
                let summary = event.kind.compaction_summary();
                // A micro round (time-based) rewrites tool-result bodies IN
                // PLACE: it drops no message, so its boundary is not a fold at
                // all. Clearing here would delete the whole conversation the
                // resumed session still owns — the pre-round instructions and
                // answers the live store kept verbatim. The record is
                // summary-less like a legacy rebuild boundary, which is why
                // this case has to be named explicitly instead of inferred
                // from the summary's absence.
                if event.kind.compaction_strategy() == "micro" {
                    continue;
                }
                // The compaction boundary (contract 027 revision): every
                // pre-boundary event is already folded into the summary — see
                // the helper for the full rationale. Contract 199: a partial
                // round transforms the current array by its mode instead of
                // clearing it.
                match event.kind.compaction_mode() {
                    "from" => state.compaction_from(summary, event.kind.compaction_pivot_seq()),
                    "up_to" => state.compaction_up_to(summary, event.kind.compaction_pivot_seq()),
                    _ => reconstruct_compaction(&mut state, summary),
                }
            }
            _ => {}
        }
    }
    state.flush_pending_assistant();
    state.drain_deferred_reminders();
    // Well-formedness invariant (contract 064): every assistant message that
    // carries tool calls is immediately followed by the tool messages
    // answering all of them. The resolution filter maintains this for any
    // event tail. The guard is a HARD assert in every profile: a release
    // build once sent the broken history to the provider as an upstream 400
    // (the debug_assert vanished exactly where the operator lived).
    assert!(
        well_formed_tool_pairs(&state.messages),
        "reconstructed messages must pair every assistant tool call with its results; unpaired: {}",
        unpaired_tool_calls(&state.messages)
    );
    (state.messages, state.seqs)
}

/// Lands one tool result into the reconstruction state: flushes the pending
/// assistant segment first (the wire order invariant), resolves the spilled
/// preview placeholder and pushes the tool message. An image reference
/// (contract 181) rebuilds the STRUCTURED parts face so the resumed prefix
/// carries the same bytes the provider already saw.
fn reconstruct_tool_result(
    state: &mut ReconState,
    call_id: &str,
    reference: &shadow_protocol::ToolResultRef,
) {
    state.flush_pending_assistant();
    if let Some((media_type, data)) = reference.as_image() {
        state.push_stamped(shadow_provider::ChatMessage::tool_result_parts(
            call_id.to_owned(),
            vec![shadow_provider::ContentPart::Image {
                media_type: media_type.to_owned(),
                data: data.to_owned(),
                width: None,
                height: None,
            }],
        ));
        return;
    }
    let text = reference.display_text();
    state.push_stamped(shadow_provider::ChatMessage::tool_result(
        call_id.to_owned(),
        text,
    ));
}

/// Applies one compaction boundary to the reconstruction state (contract 027
/// revision): every pre-boundary event is already folded into the summary, so
/// the accumulated history drops and the state restarts from the summary
/// message — without this the resumed session replayed the FULL pre-compaction
/// event stream and the round had no effect past restart. Under the
/// fork-at-zero child layout the boundary is the child's first event, so the
/// dropped prefix is empty there; the helper also heals legacy layouts where a
/// boundary sits mid-stream. A boundary without a summary body (legacy
/// summary-less events) still clears the prefix.
fn reconstruct_compaction(state: &mut ReconState, summary: Option<&str>) {
    state.flush_pending_assistant();
    state.messages.clear();
    state.assistant_text.clear();
    state.tool_calls.clear();
    state.has_assistant = false;
    state.has_tools = false;
    state.reasoning.clear();
    if let Some(summary) = summary {
        state.push_stamped(shadow_core::compaction::summary_message(summary));
    }
}

/// The user-role replay text of one `!` direct exec (contract 141): a Ran
/// header, the fenced captured output and the terminal-status footnote — the
/// shape the reference implementations inject, so the model can tell a user
/// run apart from its own tool rounds and cite the output it sees. The fence
/// widens to four backticks when the output itself contains a fence, so the
/// captured text cannot break out of the quoted block. Shared by the live
/// injection path (interactive) and the reconstruction path (resume) so the
/// two wire shapes stay byte-identical.
pub(crate) fn bash_exec_replay_text(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    timed_out: bool,
) -> String {
    let status = match (exit_code, timed_out) {
        (Some(code), _) => format!("(exit code {code})"),
        (None, true) => "(timed out)".to_owned(),
        (None, false) => "(cancelled)".to_owned(),
    };
    let fence = if output.contains("```") {
        "````"
    } else {
        "```"
    };
    format!("Ran `{command}`\n{fence}\n{output}\n{fence}\n{status}")
}

/// Appends one model-requested invocation to the pending assistant segment
/// (contract 002 tool loop): the OpenAI-compatible wire shape is pinned here
/// so the announcement cannot drift from what the adapters translate.
/// A repeated call id within the same segment is the pre_tool_use hook
/// rewrite's follow-up event (contract 163 F3) — it OVERRIDES the announced
/// arguments with the form the event stream last announced for the id (the
/// live store's announcement keeps the PRE-rewrite arguments; the rewrite
/// covers the event-recorded input the resume face replays) instead of
/// appending a duplicate that the provider rejects as a duplicate id
/// (contract 064 批2修订, third-party review N2).
fn push_tool_call(
    tool_calls: &mut Vec<shadow_provider::ToolCall>,
    call_id: &str,
    tool_name: &str,
    arguments: &serde_json::Value,
) {
    if let Some(existing) = tool_calls.iter_mut().find(|call| call.id == call_id) {
        existing.function.arguments = arguments.to_string();
        return;
    }
    tool_calls.push(shadow_provider::ToolCall {
        id: call_id.to_owned(),
        r#type: "function".to_owned(),
        function: shadow_provider::ToolCallFunction {
            name: tool_name.to_owned(),
            arguments: arguments.to_string(),
        },
    });
}

/// The workspace guard suite's re-entry into the production reconstruction
/// (contract 072): the invariant is checked against the real path, not a
/// copy.
#[must_use]
pub fn reconstruct_for_guards(events: &[Event]) -> Vec<shadow_provider::ChatMessage> {
    reconstruct_messages(events)
}

/// True when every assistant message carrying tool calls is immediately
/// followed by the `tool` messages covering all of its call ids — the
/// provider-side pairing requirement the reconstruction must never violate
/// (contract 064).
#[must_use]
pub fn well_formed_tool_pairs(messages: &[shadow_provider::ChatMessage]) -> bool {
    for (index, message) in messages.iter().enumerate() {
        if let Some(calls) = &message.tool_calls
            && !calls.is_empty()
        {
            let answered: std::collections::HashSet<&str> = messages[index + 1..]
                .iter()
                .take_while(|m| m.role == "tool")
                .filter_map(|m| m.tool_call_id.as_deref())
                .collect();
            if !calls.iter().all(|c| answered.contains(c.id.as_str())) {
                return false;
            }
        }
    }
    true
}

/// The unpaired tool-call ids, in order — the diagnostic face of the
/// contract-064 pairing invariant.
#[must_use]
pub fn unpaired_tool_calls(messages: &[shadow_provider::ChatMessage]) -> String {
    let mut unpaired: Vec<String> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        if let Some(calls) = &message.tool_calls
            && !calls.is_empty()
        {
            let answered: std::collections::HashSet<&str> = messages[index + 1..]
                .iter()
                .take_while(|m| m.role == "tool")
                .filter_map(|m| m.tool_call_id.as_deref())
                .collect();
            for call in calls {
                if !answered.contains(call.id.as_str()) {
                    unpaired.push(call.id.clone());
                }
            }
        }
    }
    unpaired.join(", ")
}

/// Parses the numeric suffix of a `turn-<n>` id.
pub(crate) fn turn_number(turn_id: &str) -> usize {
    turn_id
        .strip_prefix("turn-")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// Assembles the assistant text from the event stream: the protocol's
/// retained projection (contract 216 revision) drops the fragments a
/// mid-stream retry abandoned, so `shadow run`'s stdout / `--json` text is
/// the reply the message store actually holds.
fn assistant_text(events: &[Event]) -> String {
    shadow_protocol::retained_streamed_text(events).concat()
}

/// Resolves the `[web.search]` section for one entry point (contract 156):
/// the single call face over `shadow-config`'s resolver. `Err` is a startup
/// FAILURE naming the offending key (048 discipline — a misdeclared
/// `api_key_env` or a both-configured-no-selector config must not silently
/// degrade to a no-web session); the both-configured warning is emitted
/// here, once, at the entry point where the user sees it.
pub(crate) fn resolve_web_search(
    config: Option<&shadow_config::Config>,
) -> Result<Option<shadow_core::toolkit::WebSearchTarget>, String> {
    match shadow_config::web_search_from_config(config) {
        Ok(Some(resolved)) => {
            if let Some(ignored) = &resolved.ignored_provider {
                err_out(format!(
                    "shadow: warning: both web search providers carry credentials; using `{}`, \
                     ignoring `{}` (set web.search.provider to change)",
                    resolved.provider, ignored
                ));
            }
            Ok(Some(shadow_core::toolkit::WebSearchTarget {
                provider: resolved.provider,
                api_key: resolved.api_key,
                base_url: resolved.base_url,
            }))
        }
        Ok(None) => Ok(None),
        Err(error) => Err(format!("web search config error — {error}")),
    }
}

/// Resolves the `[mcp.servers]` section into wiring servers (contract 161):
/// the single conversion face over `shadow-config`'s resolver. `Err` is a
/// classified diagnostic naming the offending server; unlike
/// [`resolve_web_search`] (whose caller FAILS the startup), the MCP caller
/// reports it and degrades — a misdeclared server costs that server's tools
/// only, never the session (contract 161 decision: degradation, not abort).
pub(crate) fn resolve_mcp_servers(
    config: Option<&shadow_config::Config>,
) -> Result<Vec<shadow_mcp::McpWiringServer>, String> {
    let entries = shadow_config::mcp_servers_from_config(config)
        .map_err(|error| format!("shadow: mcp config error — {error}"))?;
    // The `vault://` resolver bridges ONCE: env and header references
    // resolve here, at the config→wiring conversion — references never
    // cross into shadow-mcp, and a resolution failure rejects THAT server
    // with a named line while the rest keep wiring (REQ-SHADOW-040-MCP).
    let vault = config.and_then(shadow_config::Config::vault_source);
    let mut servers = Vec::new();
    for entry in entries {
        // Per-server isolation: the conversion runs to ITS OWN Result
        // boundary, so a resolution failure rejects THIS server with a
        // named stderr line while the rest keep wiring (REQ-SHADOW-040).
        let build =
            |entry: &shadow_config::McpServerEntry| -> Result<shadow_mcp::McpWiringServer, String> {
                let timeout = std::time::Duration::from_secs(entry.connect_timeout_secs);
                // The classification dance itself is the vault crate's
                // single source; this adapter only bridges the
                // config-installed source trait.
                let resolved = |value: &str| -> Result<String, String> {
                    let adapter;
                    let resolver = match vault {
                        Some(source) => {
                            adapter = |reference: &shadow_vault::VaultReference| {
                                source.resolve(reference)
                            };
                            Some(
                                &adapter
                                    as &dyn Fn(
                                        &shadow_vault::VaultReference,
                                    )
                                        -> Result<String, String>,
                            )
                        }
                        None => None,
                    };
                    shadow_vault::resolve_secret_text(value, resolver)
                };
                match &entry.declaration {
                    shadow_config::McpServerDeclaration::Stdio { argv, env } => {
                        let mut resolved_env = Vec::with_capacity(env.len());
                        for (name, value) in env {
                            let value =
                                resolved(value).map_err(|error| format!("env {name}: {error}"))?;
                            resolved_env.push((name.clone(), value));
                        }
                        Ok(shadow_mcp::McpWiringServer::stdio(
                            entry.name.clone(),
                            argv.clone(),
                            resolved_env,
                            entry.trusted,
                            timeout,
                        ))
                    }
                    shadow_config::McpServerDeclaration::Remote { url, headers } => {
                        let mut resolved_headers = Vec::with_capacity(headers.len());
                        for (name, value) in headers {
                            let value = resolved(value)
                                .map_err(|error| format!("header {name}: {error}"))?;
                            resolved_headers.push((name.clone(), value));
                        }
                        Ok(shadow_mcp::McpWiringServer::remote(
                            entry.name.clone(),
                            url.clone(),
                            entry.trusted,
                            timeout,
                        )
                        .with_headers(resolved_headers))
                    }
                }
            };
        match build(&entry) {
            Ok(server) => servers.push(server),
            Err(error) => err_out(format!(
                "shadow: mcp server `{}` skipped — {error}",
                entry.name
            )),
        }
    }
    Ok(servers)
}

/// Connects declared MCP servers and injects their tools into the registry
/// (contract 161), the single wiring point the three entry points share.
/// Per-server failures degrade that server only: one warning line to
/// stderr, the rest of the registry and the session build as usual.
/// Returns the wiring reports (contract 183): wired servers with their
/// registered tools, plus the names of declared-but-failed servers so no
/// presentation surface can pretend an unreachable server does not exist.
///
/// Contract 186: the aggregate face for the run / rpc / serve entries —
/// handshakes run concurrently under `MCP_CONNECT_CONCURRENCY` and the
/// full table lands before the first request. The interactive entry uses
/// the split faces ([`start_mcp_background_wiring`]'s
/// `declared_mcp_servers` + [`land_mcp_wiring`]) over the same
/// implementation.
pub(crate) async fn wire_mcp_into_registry(
    registry: &shadow_core::toolkit::ToolRegistry,
    config: Option<&shadow_config::Config>,
) -> (
    Vec<shadow_mcp::McpServerReport>,
    Vec<String>,
    Vec<shadow_mcp::McpWiringWarning>,
) {
    let Some(servers) = declared_mcp_servers(config) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let (reports, failed, warnings) = land_mcp_wiring(
        registry,
        &servers,
        handshake_for(&servers).await,
        &[],
        McpWarningsFace::Stderr,
    );
    (reports, failed, warnings)
}

/// Maps wiring failures to session `error` events (contract 012 事件流,
/// review finding MC-4): the single mapping face every entry consumes. The
/// event kind rides `McpWiringWarning::event_kind` (which derives from
/// `McpErrorKind`), never a hand-written string. Registration diagnostics
/// (`shadow_mcp::REGISTRATION_WARNING_LABEL`: contract-077 skips,
/// contract-164 takeovers) map to `None` — a degraded registration is not
/// a wiring failure and never enters the stream. Events with no session
/// behind them (rpc owns no rollout session, serve's sessions are
/// per-connection and postdate the wiring) simply stay unmapped — their
/// stderr warning face is the observable surface there.
pub(crate) fn wiring_error_events(
    warnings: &[shadow_mcp::McpWiringWarning],
) -> Vec<shadow_protocol::Event> {
    warnings
        .iter()
        .filter_map(|warning| {
            let kind = warning.event_kind()?;
            Some(shadow_protocol::Event {
                seq: 0,
                ts: shadow_core::agent::session_clock().now(),
                turn_id: String::new(),
                kind,
                origin: None,
            })
        })
        .collect()
}

/// The one landing face for mapped wiring-failure events (review fix):
/// maps through [`wiring_error_events`] and appends non-empty batches —
/// both session entries (run + interactive) consume it, so the
/// empty-batch guard and the best-effort failure face cannot drift apart.
pub(crate) fn append_wiring_error_events(
    store: &shadow_rollout::SessionStore,
    session_id: &str,
    warnings: &[shadow_mcp::McpWiringWarning],
) {
    let events = wiring_error_events(warnings);
    if events.is_empty() {
        return;
    }
    let _ = store.append_batch(session_id, &events);
}

/// Resolves the declared MCP wiring servers (contract 186 split face):
/// `None` when nothing is declared or the declaration is unusable — the
/// unusable case already emitted its config-error line (degradation, not
/// abort; the session keeps building without MCP tools).
pub(crate) fn declared_mcp_servers(
    config: Option<&shadow_config::Config>,
) -> Option<Vec<shadow_mcp::McpWiringServer>> {
    let servers = match resolve_mcp_servers(config) {
        Ok(servers) => servers,
        Err(error) => {
            // A misdeclared server is a config error, not a silent skip;
            // the session keeps building (degradation, not abort), but the
            // user must see why no MCP tools are present.
            err_out(error);
            return None;
        }
    };
    (!servers.is_empty()).then_some(servers)
}

/// Resolves `[lsp.servers]` declarations into `shadow-lsp` manager configs
/// (contract 203). Per-server misdeclarations arrive as classified errors in
/// the config layer's error list — each prints one stderr line while the
/// well-formed servers still resolve (degradation, not abort).
pub(crate) fn resolve_lsp_servers(
    config: Option<&shadow_config::Config>,
) -> Result<(Vec<shadow_lsp::LspServerConfig>, usize), String> {
    let resolved = shadow_config::lsp_servers_from_config(config)
        .map_err(|error| format!("shadow: lsp config error — {error}"))?;
    for error in &resolved.errors {
        err_out(format!("shadow: lsp config error — {error}"));
    }
    let servers = resolved
        .servers
        .into_iter()
        .map(|entry| {
            let mut server = shadow_lsp::LspServerConfig::new(
                entry.name,
                entry.command,
                entry.extension_to_language.into_iter().collect(),
            );
            server.env = entry.env.into_iter().collect();
            server.diagnostics = entry.diagnostics;
            server.startup_timeout = std::time::Duration::from_secs(entry.startup_timeout_secs);
            server.shutdown_timeout = std::time::Duration::from_secs(entry.shutdown_timeout_secs);
            server.restart_on_crash = entry.restart_on_crash;
            server.max_restarts = entry.max_restarts;
            server.initialization_options = entry.initialization_options;
            server.settings = entry.settings;
            server
        })
        .collect();
    Ok((servers, resolved.max_open_documents))
}

/// Resolves the declared LSP wiring servers (contract 203 split face):
/// `None` when nothing is declared or every declaration is unusable — the
/// unusable entries already emitted their config-error lines (the session
/// keeps building without the lsp tool).
pub(crate) fn declared_lsp_servers(
    config: Option<&shadow_config::Config>,
) -> Option<(Vec<shadow_lsp::LspServerConfig>, usize)> {
    let (servers, max_open_documents) = match resolve_lsp_servers(config) {
        Ok(resolved) => resolved,
        Err(error) => {
            err_out(error);
            return None;
        }
    };
    (!servers.is_empty()).then_some((servers, max_open_documents))
}

/// Builds the LSP manager over the declared servers and registers the `lsp`
/// tool (contract 203 装配决策): building the manager only builds the route
/// table — NO server process spawns here (lazy spawn on the first file
/// access). `None` config or zero well-formed servers register nothing and
/// print nothing (the zero-surface face). Returns the manager so the caller
/// can wire the 204 faces (diagnostics listener, session-exit reaping).
pub(crate) fn wire_lsp_into_registry(
    registry: &shadow_core::toolkit::ToolRegistry,
    config: Option<&shadow_config::Config>,
) -> Option<std::sync::Arc<shadow_lsp::LspRouter>> {
    let (servers, max_open_documents) = declared_lsp_servers(config)?;
    let manager = std::sync::Arc::new(shadow_lsp::LspRouter::new(servers, max_open_documents));
    for warning in manager.conflict_warnings() {
        err_out(format!("shadow: warning: {warning}"));
    }
    registry.register(std::sync::Arc::new(shadow_lsp::LspTool::new(
        std::sync::Arc::clone(&manager),
    )));
    Some(manager)
}

/// Attaches the two 204 context faces (edit-sync hook + turn-boundary
/// diagnostics source) over one manager — the SINGLE assembly point for the
/// four entries (review round D6: the nine-line block was copy-pasted across
/// interactive/run/rpc/serve, and two of the review's missed-arm findings
/// were exactly that kind of drift; the type system does not catch a
/// half-wired entry, a single implementation does).
pub(crate) fn attach_lsp_faces(
    context: shadow_core::ToolContext,
    manager: Option<&std::sync::Arc<shadow_lsp::LspRouter>>,
) -> shadow_core::ToolContext {
    match manager {
        Some(manager) => context
            .with_lsp_edit_hook(std::sync::Arc::clone(manager)
                as std::sync::Arc<dyn shadow_core::toolkit::LspEditHook>)
            .with_lsp_diagnostics(std::sync::Arc::clone(manager)
                as std::sync::Arc<dyn shadow_core::toolkit::LspDiagnosticsSource>),
        None => context,
    }
}

/// Reaps every live LSP server at session end (contract 204 exit arm) —
/// the SINGLE teardown point paired with [`attach_lsp_faces`]' single
/// assembly point (review round #14: the D6 drift class lived on the
/// teardown side too — the entries each re-implemented the same if-let +
/// `shutdown_all` block with their own comment, and rpc's EOF arm was
/// itself restored by a review round as exactly that kind of missed arm).
/// `serve` is the documented exemption: its manager's lifetime is the
/// PROCESS lifetime (no session exit funnel; kill_on_drop is the
/// backstop), so it never calls this.
pub(crate) async fn reap_lsp(lsp_manager: Option<&std::sync::Arc<shadow_lsp::LspRouter>>) {
    if let Some(manager) = lsp_manager {
        manager.shutdown_all().await;
    }
}

/// Runs every declared handshake concurrently (contract 186) — the half a
/// background task owns. Registration never happens here: it lands in the
/// caller ([`land_mcp_wiring`]) so the interactive entry can keep the
/// registry write inside its event-loop arm.
async fn handshake_for(
    servers: &[shadow_mcp::McpWiringServer],
) -> Vec<shadow_mcp::HandshakeOutcome> {
    shadow_mcp::handshake_all(servers).await
}

/// Consumes the handshake outcomes: registration in declaration order,
/// warning lines, and the failed-server list (contract 186 registration
/// half — the same single implementation the aggregate face runs).
///
/// `warnings_face` picks where the wiring warnings go (contract 186
/// revision): `Stderr` keeps the aggregate run/rpc/serve face (headless,
/// no alternate screen); the interactive event-loop arm passes `Notice`
/// — a raw stderr write inside the alternate screen corrupts the ratatui
/// grid offset (the phantom-row class), so the warnings ride the timeline
/// channel instead and the caller renders them.
pub(crate) fn land_mcp_wiring(
    registry: &shadow_core::toolkit::ToolRegistry,
    servers: &[shadow_mcp::McpWiringServer],
    outcomes: Vec<shadow_mcp::HandshakeOutcome>,
    reserved: &[(String, Vec<shadow_mcp::ReservedHandle>)],
    warnings_face: McpWarningsFace,
) -> (
    Vec<shadow_mcp::McpServerReport>,
    Vec<String>,
    Vec<shadow_mcp::McpWiringWarning>,
) {
    let (reports, failed, warnings, _face) =
        land_mcp_wiring_with_face(registry, servers, outcomes, reserved, warnings_face, None);
    (reports, failed, warnings)
}

/// [`land_mcp_wiring`] plus the contract-226 capability face: the connected
/// client map (already shared with the resource tools the registration just
/// landed) and the prompt commands the interactive loop registers into its
/// dispatcher.
pub(crate) fn land_mcp_wiring_with_face(
    registry: &shadow_core::toolkit::ToolRegistry,
    servers: &[shadow_mcp::McpWiringServer],
    outcomes: Vec<shadow_mcp::HandshakeOutcome>,
    reserved: &[(String, Vec<shadow_mcp::ReservedHandle>)],
    warnings_face: McpWarningsFace,
    t0_hub: Option<&shadow_mcp::McpResourcesHub>,
) -> (
    Vec<shadow_mcp::McpServerReport>,
    Vec<String>,
    Vec<shadow_mcp::McpWiringWarning>,
    shadow_mcp::McpCapabilityFace,
) {
    // The reserved face (contract 186 revision): a server whose handshake
    // succeeded AND whose tools rode the wire from T0 connects its
    // reserved slots in place — no registry mutation beyond the identical
    // definition, no prefix change, no notice.
    let reserved_by_server: std::collections::HashMap<&str, &Vec<shadow_mcp::ReservedHandle>> =
        reserved
            .iter()
            .map(|(name, handles)| (name.as_str(), handles))
            .collect();
    for (server, outcome) in servers.iter().zip(&outcomes) {
        if let Ok(wired) = &outcome.result
            && let Some(handles) = reserved_by_server.get(server.name.as_str())
        {
            for handle in *handles {
                handle.connect(registry, &wired.client);
            }
        }
    }
    // Catalog-miss servers still land the classic way: register_wired
    // registers their tools now (one early-session prefix change — the
    // pre-revision behavior). Reserved servers ride the report face only;
    // the report summaries derive from the reserved handles in shadow-mcp
    // (contract 183 revision: the name mapping lived here only to feed the
    // retired name-only report shape).
    let declared: Vec<String> = servers.iter().map(|server| server.name.clone()).collect();
    let (reports, warnings, face) =
        shadow_mcp::register_wired_with_capabilities(registry, servers, outcomes, reserved, t0_hub);
    // The failed list is declaration minus wired, so only servers with no
    // report at all count as unreachable.
    let wired: Vec<&str> = reports.iter().map(|report| report.name.as_str()).collect();
    let mut failed = declared;
    failed.retain(|name| !wired.contains(&name.as_str()));
    // Warning face (contract 186 revision): the headless aggregate face
    // prints each warning to stderr; the interactive face returns them so
    // the event-loop arm can land them on the timeline (never a raw
    // stderr write inside the alternate screen).
    match warnings_face {
        McpWarningsFace::Stderr => {
            for warning in &warnings {
                err_out(format!(
                    "shadow: warning: mcp server `{}` failed ({}): {}",
                    warning.server, warning.kind, warning.message
                ));
            }
        }
        McpWarningsFace::Timeline => {}
    }
    (reports, failed, warnings, face)
}

/// Where [`land_mcp_wiring`] sends its wiring warnings (contract 186
/// revision): stderr for the headless faces, the timeline channel for the
/// interactive event-loop arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpWarningsFace {
    /// Headless faces (run/rpc/serve): print each warning to stderr.
    Stderr,
    /// Interactive arm: return the warnings; the caller renders them.
    Timeline,
}

/// The interactive entry's background MCP wiring (contract 186): the
/// resolved declaration paired with the task running every handshake
/// concurrently. The event loop's wiring arm awaits the handle, then lands
/// the registration through [`land_mcp_wiring`] INSIDE the loop — the
/// registry write, the prompt rebuild and the timeline notice all stay on
/// the loop's side of the boundary (TUI renders, the loop decides).
pub(crate) struct McpBackgroundWiring {
    /// The resolved declaration (empty when nothing usable was declared —
    /// the config-error line already went to stderr).
    pub servers: Vec<shadow_mcp::McpWiringServer>,
    /// The concurrent handshake task, taken once by the event loop's wiring
    /// arm (`None` after it landed, so the select condition goes quiet).
    pub outcomes: Option<tokio::task::JoinHandle<Vec<shadow_mcp::HandshakeOutcome>>>,
    /// The assembly-time prompt layer snapshot (contract 158 discipline):
    /// the rebuild composes over THESE frozen strings plus the loop's live
    /// registry, so a mid-session disk change can never flip a session
    /// layer while only the tool listing grows. Filled after the memory
    /// assembly (`None` until then — a landing before the prompt exists
    /// would rebuild from an incomplete snapshot).
    pub layers: Option<SessionPromptLayers>,
    /// The T0 reserved handles per server (contract 186 revision): the
    /// catalog-cache hits registered RESERVED tools before the first
    /// request; the landing connects them in place. Only servers WITH a
    /// catalog entry appear — catalog-missing servers land the classic
    /// late-registration way.
    pub reserved: Vec<(String, Vec<shadow_mcp::ReservedHandle>)>,
    /// The adopted subagent specs (agents audit AG-3): when MCP wiring was
    /// pending at assembly, the tool registry only becomes FINAL once the
    /// landing arm has registered the handshake results — the deferred
    /// definition tool-name verification rides this handle so it runs at
    /// exactly that point. Empty on every other path (the assembly-time
    /// check already ran against a final registry).
    pub agent_specs: Vec<shadow_core::subagent::SubagentSpec>,
    /// The contract-226 resource hub: the two resource tools registered at
    /// T0 over this SHARED instance (the tool-table prefix is complete from
    /// the first request, contract 186); the landing fills it. `None` when
    /// no server was declared (Minimal profile, empty declaration).
    pub t0_hub: Option<shadow_mcp::McpResourcesHub>,
}

impl McpBackgroundWiring {
    /// True when there is nothing left to land (no declaration survived, or
    /// the wiring arm already consumed the task).
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty() || self.outcomes.is_none()
    }

    /// The server names whose tools rode the wire from T0 (catalog-cache
    /// hits): the landing notices skip them — their tools never appeared
    /// or disappeared, so there is nothing to announce.
    pub fn reserved_names(&self) -> Vec<String> {
        self.reserved
            .iter()
            .filter(|(_, handles)| !handles.is_empty())
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// Starts the background wiring for the interactive entry (contract 186):
/// resolves the declaration, spawns the concurrent handshakes, and returns
/// immediately — the first frame never waits on an `npx` child. The task is
/// detached except for the handle: a session that exits before the
/// handshakes finish simply drops it (tokio aborts the task; the spawned
/// stdio children ride their `kill_on_drop`).
pub(crate) fn start_mcp_background_wiring(
    registry: &shadow_core::toolkit::ToolRegistry,
    config: Option<&shadow_config::Config>,
) -> McpBackgroundWiring {
    let servers = declared_mcp_servers(config).unwrap_or_default();
    // The T0 face (contract 186 revision): a catalog-cache hit registers
    // the server's advertised tools over RESERVED slots BEFORE the first
    // request — the prompt and the wire table are complete from the start,
    // so the landing cannot invalidate the prompt-cache prefix.
    let mut reserved: Vec<(String, Vec<shadow_mcp::ReservedHandle>)> = Vec::new();
    for server in &servers {
        if let Some(entry) = shadow_mcp::catalog::load(server) {
            let tools = shadow_mcp::register_from_catalog(registry, server, &entry);
            if !tools.is_empty() {
                reserved.push((server.name.clone(), tools));
            }
        }
    }
    if servers.is_empty() {
        return McpBackgroundWiring {
            servers,
            outcomes: None,
            layers: None,
            reserved,
            agent_specs: Vec::new(),
            t0_hub: None,
        };
    }
    // Contract 226 at T0: the two resource tools join the table NOW (one
    // shared hub, empty until the landing fills it) — the prefix is complete
    // from the first request and never moves mid-session (contract 186).
    let t0_hub = shadow_mcp::McpResourcesHub::default();
    let refused = shadow_mcp::register_mcp_resource_tools(registry, &t0_hub);
    debug_assert!(
        refused.is_empty(),
        "the T0 table is the fresh builtin registry — nothing owns these names: {refused:?}"
    );
    let handshake_servers = servers.clone();
    let outcomes = tokio::spawn(async move { shadow_mcp::handshake_all(&handshake_servers).await });
    McpBackgroundWiring {
        servers,
        outcomes: Some(outcomes),
        layers: None,
        reserved,
        agent_specs: Vec::new(),
        t0_hub: Some(t0_hub),
    }
}

/// [`start_mcp_background_wiring`] under an explicit startup profile
/// (contract 207): Minimal returns the empty wiring WITHOUT calling the
/// background task — no declaration read, no catalog read, no handshake
/// spawn, no reserved registration, and no prompt recomposition can ever
/// land (the interactive event loop's wiring arm sees `outcomes: None`).
pub(crate) fn mcp_background_wiring_for_profile(
    registry: &shadow_core::toolkit::ToolRegistry,
    config: Option<&shadow_config::Config>,
    startup_profile: shadow_protocol::StartupProfile,
) -> McpBackgroundWiring {
    if startup_profile.is_minimal() {
        return McpBackgroundWiring {
            servers: Vec::new(),
            outcomes: None,
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
    }
    start_mcp_background_wiring(registry, config)
}

/// This is the one CLI assembly factory — `run` and `rpc` both route
/// through it so the two entry points cannot drift. The web-search target
/// arrives pre-resolved (see [`resolve_web_search`]): the factory attaches,
/// it never re-resolves, so a config error fails the entry point instead of
/// silently degrading here.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a distinct resolved input from the entry point (permission mode, trust rules, sandbox, resolved targets); a parameter struct would only relabel the same flat resolution the entries perform"
)]
pub(crate) fn gated_context(
    cwd: std::path::PathBuf,
    no_approve: bool,
    mode: &str,
    rules: shadow_execpolicy::rules::RuleFile,
    sandbox: Option<Arc<dyn shadow_core::toolkit::SandboxGate>>,
    additional_dirs: shadow_core::toolkit::AdditionalDirsSlot,
    config: Option<&shadow_config::Config>,
    web_search: Option<shadow_core::toolkit::WebSearchTarget>,
    accepts_images: bool,
) -> ToolContext {
    let mut context = ToolContext::new(cwd.clone(), std::env::temp_dir());
    context.set_permission(Some(Arc::new(shadow_core::PolicyGate::new(
        crate::permission_model(no_approve, mode, rules),
    ))));
    context.set_sandbox(sandbox);
    // The SAME slot the sandbox gate holds (2026-10-03 review F-8): the
    // entry point created one slot and threaded it to both, so `/add-dir`
    // and the boundary share a single source.
    context.set_additional_dirs(additional_dirs);
    // [ssh] endpoint resolution (contract 121/125): absent when shadow.toml
    // has no [ssh] section — the ssh tool then reports its explicit
    // configuration error; a misconfigured section carries its classified
    // error so the tool names the exact problem. A resolved endpoint is
    // attached through the SAME `with_ssh` injection point the SDK exposes
    // (contract 128: the CLI is the first embedder). Only a key-file PATH
    // travels; key material and passwords never enter the context
    // (contract 030 boundary). Session cache: one dial per context,
    // reused across calls (contract 124).
    match config.map(ssh_endpoint_from_config) {
        Some(Ok(endpoint)) => {
            // `with_ssh` assembles endpoint AND session slot in one step
            // (contract 124 R7 single assembly point).
            context = context.with_ssh(endpoint);
        }
        Some(Err(error)) => {
            context.set_ssh(Some(shadow_core::toolkit::SshTarget::Misconfigured(error)));
        }
        None => {}
    }
    // Operator-trusted bash command prefix (contract 129): assembled at the
    // same single point as the [ssh] endpoint. The key is
    // security-classified, so a project-layer `shadow.toml` was already
    // stripped during config merge (contract 008/129) — only
    // global/env/trusted-local layers can supply shell code that runs
    // ahead of every `bash` command.
    if let Some(prefix) = config.and_then(bash_command_prefix_from_config) {
        context = context.with_bash_command_prefix(prefix);
    }
    // [web.search] target (contract 156): the entry point already resolved
    // the config (resolve_web_search) — a resolution error never reaches
    // here, it fails the entry; `Some` attaches the provider and the
    // registration face adds the tool, `None` leaves it off the model's
    // tool table.
    if let Some(target) = web_search {
        context = context.with_web_search(target);
    }
    // Per-call execution timeout (2026-09-01 CC parity): `[tools]
    // exec_timeout_secs` resolved through shadow-config's single-source
    // resolver (default 120 s, cap 600 s). `gated_context` is the one CLI
    // assembly factory (run / rpc / serve route through it), so no entry
    // can keep the stale default. A resolution error is the caller's
    // classified startup failure — the entries resolve BEFORE calling
    // this factory (139 type-strict discipline: a mistyped value never
    // silently keeps the default), so `expect` here only re-arms that
    // contract; the resolver is deterministic over the same config.
    let exec_timeout = shadow_config::resolve_tool_limits(config)
        .unwrap_or_else(|error| panic!("tool limits resolve before gated_context: {error}"));
    context = context.with_exec_timeout(exec_timeout.exec_timeout);
    // Image-input acceptance (contract 181): resolved from the provider
    // capability by the entry point — the tool layer reads the flag,
    // never the vendor.
    context = context.with_accepts_images(accepts_images);
    // File checkpointing (contract 193): assembled here so every host
    // face that routes through this factory shares one engine — the
    // write-before-edit backup single point AND the turn-snapshot source.
    // Disabled by config means no engine: the tools keep their exact
    // pre-193 behavior. The pool is project-local (2026-10-03 revision) and
    // assembly no longer depends on HOME; the legacy global pool rides
    // along as a read-only fallback for pre-revision sessions. The rpc face
    // stands the engine back down (`without_file_history`): it never
    // persists a session file, so no checkpoint line could ever index the
    // blobs.
    let checkpointing = shadow_config::checkpointing_from_config(config).unwrap_or_else(|error| {
        panic!("checkpointing config resolves before gated_context: {error}")
    });
    if checkpointing {
        let engine =
            shadow_core::filehistory::FileHistory::new(shadow_config::file_history_dir(&cwd), cwd)
                .with_legacy_root(shadow_config::legacy_file_history_dir());
        context = context.with_file_history(std::sync::Arc::new(engine));
    }
    // Read-before-write freshness ledger (contract 225): ALWAYS wired —
    // unlike checkpointing it is not a config-gated capability but the
    // disk-safety discipline itself (an unwired context would let edit /
    // write / apply_patch overwrite files the model never read). Every
    // CLI mode (run / interactive / serve / rpc) routes through this
    // factory, so this is the whole CLI wiring face; the structural
    // guard `test_read_state_wired_at_production_assembly` pins it here
    // and at the SDK factory.
    context =
        context.with_read_state(shadow_core::toolkit::read_state::ReadStateTracker::new_shared());
    context
}

/// Applies the resolved limits to a freshly wired loop (shadow-143/144).
/// MUST run before `apply_project_instructions`: the window builder rebuilds
/// the context manager — AND the installed auto-compaction driver — around
/// the resolved value (shadow-147), so prompt seeding lands on both rebuilt
/// consumers. Resolution itself lives in `shadow-config`
/// ([`shadow_config::resolve_session_limits`]): the CLI keeps only this
/// application glue, never a private parsing copy.
///
/// This is the SINGLE assembly gate every CLI mode (run / interactive /
/// serve / rpc) funnels through: the minimum supported window is enforced
/// HERE, not per entry (shadow-144 revision 2026-09-26 review fix F1 — the
/// per-entry gates missed serve and rpc).
///
/// # Errors
///
/// Returns [`shadow_core::context::UnsupportedWindowError`] when the
/// resolved (window, output-ceiling) pair sits at or below the supported
/// minimum — the auto-compaction threshold would land at zero and every
/// turn would auto-compact. Startup fails loud, never a silently degenerate
/// session.
pub(crate) fn apply_session_limits(
    agent: shadow_core::agent::AgentLoop,
    limits: &shadow_config::SessionLimits,
) -> Result<shadow_core::agent::AgentLoop, shadow_core::context::UnsupportedWindowError> {
    // The floor rides the RESOLVED output ceiling: the config override ??
    // the loop's own resolution (override ?? capability table). The budget
    // builders commute (`AgentLoop::rebuild_budget`), so applying the
    // builders after the gate cannot reorder the pair (shadow-144 revision
    // 2026-09-26).
    shadow_core::context::ContextBudget::ensure_supported_window(
        limits.context_window,
        limits.resolved_max_output_tokens(agent.resolved_max_output_tokens()),
    )?;
    let agent = agent
        .with_max_output_tokens(limits.max_output_tokens)
        .with_context_window(limits.context_window);
    let agent = match limits.turn_timeout {
        Some(timeout) => agent.with_turn_timeout(timeout),
        None => agent,
    };
    // The mid-stream retry budget (contract 216) rides the same funnel:
    // run / rpc / serve resolve ONE `provider.<active>.stream_max_retries`
    // value here, and the SDK harness mirrors the face.
    Ok(agent.with_stream_retry_budget(limits.stream_max_retries))
}

/// Builds the lifecycle-hook runner from the `[hooks.*]` configuration
/// (contract 163, 163 review fix F2) and enables it on the loop — the
/// SINGLE assembly point every CLI entry (run / interactive / rpc / serve)
/// shares. `wired_context` is the context the loop runs with (the assembly
/// return whose `subagent` slot the runner fills): its subagent runtime is
/// bridged into the hook runner so an `[hooks.<event>.agent]` section is a
/// runnable form, not a startup-accepted configuration that always fails
/// at dispatch. A resolution error (mixed forms, bad timeout, unknown
/// event) fails the startup — a misconfigured hook must never be silently
/// dropped; an empty `[hooks]` section stores `None` in the loop (the
/// zero-overhead bypass).
///
/// # Errors
///
/// The platform global agents directory (contract 164), mirroring the
/// global-skills shape: `~/.shadow/agents` (unix) /
/// `%USERPROFILE%\.shadow\agents` (windows). No base at all yields `None`
/// — never a cwd-relative path.
pub(crate) fn global_agents_dir() -> Option<std::path::PathBuf> {
    global_shadow_subdir("agents")
}

/// Builds the runtime feature-flag state from the `[flags]` section
/// (contract 164): every declared boolean key overrides the same-named
/// built-in catalogue flag. A config error (non-boolean value, unknown
/// flag name) fails the session build — the classified startup error,
/// never a silent default.
pub(crate) fn flag_state_from(
    config: Option<&shadow_config::Config>,
) -> Result<std::sync::Arc<shadow_flags::FlagState>, String> {
    let overrides = shadow_config::flags_from_config(config)?;
    let (state, warnings) = shadow_flags::FlagState::from_overrides_report(overrides);
    for warning in warnings {
        // An expired flag's override is admitted by the config gate and
        // refused by the catalogue: surface it, never let a declared value
        // silently do nothing (contract 164 review fix F12).
        crate::err_out(format!("shadow: warning: {warning}"));
    }
    Ok(std::sync::Arc::new(state))
}

/// Registers user Lua tool scripts (contract 164, third revision): BOTH
/// `[lua] enabled=true` and `experimental_lua=true` must hold, else this is
/// a no-op that neither builds a VM nor scans a directory (the zero-cost
/// red line). Two layers load when the gates are open:
///
/// - the GLOBAL operator directory `~/.shadow/lua/` — always trusted (the
///   operator's own domain, the `~/.shadow/agents` model), scripts run at
///   the Global tier so `shadow.process` / `shadow.http` are reachable;
/// - the PROJECT directory `<cwd>/.shadow/lua/` — gated on project trust
///   (an untrusted project's scripts are never loaded), scripts run at the
///   Project tier.
///
/// The project pass loads AFTER the global pass and wins same-name
/// collisions (the project-first direction skills discovery and the config
/// layer merge follow); every overridden global tool is named in a warning.
/// A config error fails the session build; a per-script failure warns and
/// skips that script only.
pub(crate) async fn wire_lua_into_registry(
    registry: &mut shadow_core::toolkit::ToolRegistry,
    flags: &shadow_flags::FlagState,
    config: Option<&shadow_config::Config>,
    cwd: &std::path::Path,
) -> Result<shadow_lua::UserToolsLoad, String> {
    wire_lua_into_registry_with_global_dir(registry, flags, config, cwd, global_lua_dir()).await
}

/// Re-runs the Lua module scan for a `/reload` WITHOUT touching the live
/// tool registry (REQ-SHADOW-043-CLI, 2026-10-24).
///
/// The command/hook payloads a reload needs are independent of the registry
/// they were bridged into — every binding carries its own sandbox arc plus
/// the registry key into that sandbox, so a throwaway registry is enough to
/// run the loader and drain them. Registering TOOLS again is deliberately not
/// done here: a tool swap would change the provider `tools` schema mid-session
/// and break the cache prefix, so tools stay as they were assembled at boot
/// and only the command table / hook runner ride the reload.
///
/// The loader's tool registrations land in the throwaway registry and are
/// dropped with it; only `commands` and `hooks` are returned. Warnings are
/// returned verbatim so the caller can surface a broken script instead of
/// silently keeping the previous bindings.
pub(crate) async fn rescan_lua_payloads_for_reload(
    flags: &shadow_flags::FlagState,
    config: Option<&shadow_config::Config>,
    cwd: &std::path::Path,
) -> Result<shadow_lua::UserToolsLoad, String> {
    let mut throwaway = shadow_core::toolkit::ToolRegistry::new();
    wire_lua_into_registry(&mut throwaway, flags, config, cwd).await
}

/// [`wire_lua_into_registry`] with the global directory injected — the
/// hermetic core the entry points wrap (tests pin behavior against fixture
/// directories instead of the process HOME, which parallel tests must not
/// mutate).
async fn wire_lua_into_registry_with_global_dir(
    registry: &mut shadow_core::toolkit::ToolRegistry,
    flags: &shadow_flags::FlagState,
    config: Option<&shadow_config::Config>,
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
) -> Result<shadow_lua::UserToolsLoad, String> {
    let disabled_load = || Ok(shadow_lua::UserToolsLoad::default());
    let enabled = shadow_config::lua_enabled_from_config(config)?;
    if !enabled || !flags.is_enabled("experimental_lua") {
        return disabled_load();
    }
    // REQ-SHADOW-037-LIMITS: the configured resource limits reach every VM
    // both tiers load (the assembly no longer hard-codes the defaults), and
    // REQ-SHADOW-037-FSROOTS resolves the configured fs-root entries against
    // the session cwd — they ride below the module-directory + project-root
    // pair each loader builds (REQ-SHADOW-037-LAYOUT: the primary root is the
    // module's own directory).
    let settings = shadow_config::lua_sandbox_settings_from_config(config)?;
    let limits = lua_limits_from_settings(&settings);
    // REQ-SHADOW-037-FSROOTS root order: [module dir (primary, built by the
    // loader), session project root, configured `lua.fs_roots` entries].
    let mut extra_roots = vec![cwd.to_path_buf()];
    extra_roots.extend(lua_fs_roots_paths(&settings.fs_roots, cwd)?);
    // Trust gate (the AGENTS.md semantics, contract 164): the PROJECT
    // scripts are executable content in the project tree — an untrusted
    // project's `.shadow/lua/` is never loaded, exactly like its
    // instruction chain. The config switch itself stays layer-free (not a
    // security key); the gate covers where the scripts come from. `None`
    // config counts as UNTRUSTED (`is_some_and`, the same direction the
    // instructions gate reads — no config means no established trust).
    // The GLOBAL layer is the operator's own domain and loads regardless of
    // project trust, so the "skipped" warning fires only when a project
    // directory actually existed and was refused — otherwise it would
    // contradict the global tools having loaded (164 fourth-revision fix).
    let trusted = config.is_some_and(shadow_config::Config::project_trusted);
    let global_dir = global_dir.filter(|dir| dir.is_dir());
    let project_dir = trusted.then(|| cwd.join(".shadow").join("lua"));
    // The warning fires when a project directory actually existed and was
    // refused — not merely because the project is untrusted (that state
    // with no scripts present is the normal default and must stay quiet).
    if !trusted && project_dir.is_none() && cwd.join(".shadow").join("lua").is_dir() {
        crate::err_out(
            "shadow: warning: project lua tool scripts skipped — this project is untrusted; \
             set SHADOW_TRUST_PROJECT=1 to load .shadow/lua/"
                .to_owned(),
        );
    }
    if global_dir.is_none() && project_dir.is_none() {
        return disabled_load();
    }
    // The `vault://` resolver bridges into every lua VM the loader builds
    // (REQ-SHADOW-040-LUA): the adapter wraps the config-installed source.
    let lua_vault: Option<std::sync::Arc<dyn shadow_lua::VaultResolver>> = config
        .and_then(shadow_config::Config::vault_source)
        .map(|source| {
            std::sync::Arc::new(LuaVaultAdapter(Arc::clone(source)))
                as std::sync::Arc<dyn shadow_lua::VaultResolver>
        });
    // Script loading builds one VM per script and runs each chunk under the
    // sandbox watchdog — blocking work that must not pin a runtime worker
    // (contract 052 discipline; 164 review fix F10). `ToolRegistry` is not
    // `Clone`, so the registry is MOVED into the blocking task and returned
    // with the warnings; the move is the borrow checker's proof of exclusive
    // access.
    let owned_registry = std::mem::take(registry);
    let (owned_registry, warnings, commands, hooks) = tokio::task::spawn_blocking(move || {
        let mut registry = owned_registry;
        let mut warnings = Vec::new();
        // REQ-SHADOW-043-LUA: the command/hook payloads ride the combined
        // load back to the host (tools keep their own registrations).
        let mut commands = Vec::new();
        let mut hooks = Vec::new();
        // Each pass is labeled so an override diagnostic names the layer the
        // REPLACED tool came from (164 fourth-revision fix: a bare name made
        // intra-pass collisions masquerade as cross-layer ones).
        let report = |pass: &str, load: shadow_lua::UserToolsLoad, warnings: &mut Vec<String>| {
            for warning in load.warnings {
                warnings.push(format!("{pass}: {warning}"));
            }
            for overridden in load.overridden {
                warnings.push(format!(
                    "tool `{}` was replaced: {pass} script `{}` took over {}",
                    overridden.name, overridden.replaced_by, overridden.incumbent
                ));
            }
        };
        if let Some(dir) = global_dir {
            let mut load = shadow_lua::register_user_tools_ext(
                &mut registry,
                &dir,
                &extra_roots,
                shadow_lua::SandboxTier::Global,
                &limits,
                lua_vault.as_ref(),
            );
            commands.append(&mut load.commands);
            hooks.append(&mut load.hooks);
            report("global", load, &mut warnings);
        }
        if let Some(dir) = project_dir {
            let mut load = shadow_lua::register_user_tools_ext(
                &mut registry,
                &dir,
                &extra_roots,
                shadow_lua::SandboxTier::Project,
                &limits,
                lua_vault.as_ref(),
            );
            commands.append(&mut load.commands);
            hooks.append(&mut load.hooks);
            report("project", load, &mut warnings);
        }
        (registry, warnings, commands, hooks)
    })
    .await
    .map_err(|e| format!("lua tool loading task failed: {e}"))?;
    *registry = owned_registry;
    for warning in warnings {
        crate::err_out(format!("shadow: warning: lua tool script: {warning}"));
    }
    Ok(shadow_lua::UserToolsLoad {
        warnings: Vec::new(),
        overridden: Vec::new(),
        commands,
        hooks,
    })
}

/// Converts the config-side lua sandbox settings into the runtime limits
/// (REQ-SHADOW-037-LIMITS). The config reader clamps both values, so the
/// conversion is lossless on every supported platform.
fn lua_limits_from_settings(
    settings: &shadow_config::LuaSandboxSettings,
) -> shadow_lua::SandboxLimits {
    shadow_lua::SandboxLimits {
        memory_bytes: settings.memory_mb.saturating_mul(1024 * 1024),
        timeout: std::time::Duration::from_secs(settings.timeout_secs),
    }
}

/// Resolves the configured fs-root entries against the session cwd
/// (REQ-SHADOW-037-FSROOTS): relative entries anchor at the cwd, absolute
/// entries pass through, and `..` components are named errors — a root that
/// walks out of the tree would defeat the boundary the strip already keyed.
/// An entry that does not resolve to an existing directory is a named
/// session-build error too: a silently skipped root would narrow the script
/// filesystem view with no diagnostic anywhere (the same no-silent-degradation
/// semantics as the `[lua]` limits).
fn lua_fs_roots_paths(
    entries: &[String],
    cwd: &std::path::Path,
) -> Result<Vec<std::path::PathBuf>, String> {
    entries
        .iter()
        .map(|entry| {
            let path = std::path::Path::new(entry);
            if path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                return Err(format!(
                    "lua.fs_roots: entry `{entry}` must not contain `..` components"
                ));
            }
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                cwd.join(path)
            };
            if !resolved.is_dir() {
                return Err(format!(
                    "lua.fs_roots: entry `{entry}` resolves to `{}`, which is not an \
                     existing directory",
                    resolved.display()
                ));
            }
            Ok(resolved)
        })
        .collect()
}

/// A directory under the operator's global `.shadow` root: the shared
/// derivation behind [`global_agents_dir`] and [`global_lua_dir`] (164
/// fourth-revision fix: the third hand copy of this shape would have drifted
/// the first time the root's resolution changed). `None` when no home base
/// is resolvable — never a cwd-relative path.
fn global_shadow_subdir(name: &str) -> Option<std::path::PathBuf> {
    let base = crate::completion::global_skills_dir()?;
    Some(base.parent().map_or(base.clone(), |p| p.join(name)))
}

/// The global lua scripts directory: `~/.shadow/lua` (unix) /
/// `%USERPROFILE%\.shadow\lua` (windows).
fn global_lua_dir() -> Option<std::path::PathBuf> {
    global_shadow_subdir("lua")
}

/// The global custom commands directory (REQ-SHADOW-043-CLI):
/// `~/.shadow/commands` (unix) / `%USERPROFILE%\.shadow\commands` (windows).
pub(crate) fn global_commands_dir() -> Option<std::path::PathBuf> {
    global_shadow_subdir("commands")
}

/// Registers the custom commands into the dispatcher (REQ-SHADOW-043-CLI):
/// global markdown, then the trust-gated project markdown, then the startup
/// Lua bindings — built-ins are PROTECTED (a custom name colliding with a
/// built-in is refused with a warning, never a clobber), custom-vs-custom
/// is last-registration-wins with a warning. Returns the Lua bindings the
/// caller keeps for the `/reload` swap face (the table rebuilds from them
/// without moving a registry key) plus the per-conflict warnings.
pub(crate) fn wire_custom_commands_into_dispatcher(
    dispatcher: &mut shadow_commands::CommandDispatcher,
    cwd: &std::path::Path,
    trusted: bool,
    lua_commands: &[shadow_lua::LuaCommandBinding],
) -> (Vec<(String, u64)>, Vec<String>) {
    wire_custom_commands_with_global_dir(
        dispatcher,
        cwd,
        trusted,
        lua_commands,
        global_commands_dir().as_deref(),
    )
}

/// The fingerprint payload for one markdown command (REQ-SHADOW-043-CONFIG):
/// the description LENGTH prefixes the separator, so a `|` inside the
/// description can never alias a different (description, body) pair. The
/// wire baseline, the `/reload` diff candidates and the `/cd` re-baseline
/// all hash these bytes — one payload shape, three readers.
pub(crate) fn command_fingerprint_payload(description: &str, body: &str) -> String {
    format!("{}|{description}|{body}", description.len())
}

/// Fingerprint entries (`name`, hash) for scanned payloads — the baseline
/// shape the `/reload` diff consumes. Sorted by name for a deterministic
/// comparison order.
pub(crate) fn command_fingerprints(
    payloads: &[shadow_commands::MarkdownCommand],
) -> Vec<(String, u64)> {
    let mut entries: Vec<(String, u64)> = payloads
        .iter()
        .map(|command| {
            let input = command_fingerprint_payload(&command.description, &command.body);
            (
                command.name.clone(),
                shadow_protocol::fnv1a(input.as_bytes()),
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

/// Scans the markdown command tiers into NAME-UNIQUE payloads with the live
/// table's own discipline (REQ-SHADOW-043-CLI / REQ-SHADOW-043-CONFIG):
/// a stock-builtin name is refused with a warning (the refusal set is the
/// FULL stock table, never the profile-filtered dispatcher — under Minimal
/// the filtered built-ins stay reserved so a custom file can never smuggle
/// a filtered name past the 207 unknown-command contract), the same name in
/// a later tier (project over global) wins with a warning, and an untrusted
/// project tier is skipped with a warning. The boot wire, the `/reload`
/// diff, the swap and the `/cd` re-baseline all read this ONE scan, so the
/// report can never drift from the table the registration path builds.
pub(crate) fn scan_command_markdown_payloads(
    global_dir: Option<&std::path::Path>,
    cwd: &std::path::Path,
    trusted: bool,
) -> (Vec<shadow_commands::MarkdownCommand>, Vec<String>) {
    let stock = shadow_commands::CommandDispatcher::new();
    let mut warnings = Vec::new();
    let mut payloads: Vec<shadow_commands::MarkdownCommand> = Vec::new();
    let fold = |scan: shadow_commands::MarkdownScan,
                source: String,
                warnings: &mut Vec<String>,
                payloads: &mut Vec<shadow_commands::MarkdownCommand>| {
        warnings.extend(
            scan.warnings
                .into_iter()
                .map(|warning| format!("{source}: {warning}")),
        );
        for command in scan.commands {
            if matches!(
                stock.get(&command.name),
                Some(shadow_commands::Command::Builtin(_))
            ) {
                warnings.push(format!(
                    "custom command `/{}` from {source} not registered (a built-in owns that name)",
                    command.name
                ));
                continue;
            }
            if let Some(existing) = payloads.iter().position(|c| c.name == command.name) {
                warnings.push(format!(
                    "custom command `/{}` from {source} replaced an earlier custom command",
                    command.name
                ));
                payloads.remove(existing);
            }
            payloads.push(command);
        }
    };
    if let Some(dir) = global_dir.filter(|dir| dir.is_dir()) {
        let scan = shadow_commands::scan_markdown_commands(dir);
        fold(
            scan,
            dir.display().to_string(),
            &mut warnings,
            &mut payloads,
        );
    }
    let project_dir = cwd.join(".shadow").join("commands");
    if project_dir.is_dir() {
        if trusted {
            let scan = shadow_commands::scan_markdown_commands(&project_dir);
            fold(
                scan,
                project_dir.display().to_string(),
                &mut warnings,
                &mut payloads,
            );
        } else {
            warnings.push(
                "project commands skipped — this project is untrusted; \
                 set SHADOW_TRUST_PROJECT=1 to load .shadow/commands/"
                    .to_owned(),
            );
        }
    }
    (payloads, warnings)
}

/// [`wire_custom_commands_into_dispatcher`] with the global directory
/// injected — the hermetic core the entry points wrap (tests pin behavior
/// against fixture directories instead of the process HOME, the same
/// discipline as the lua wire).
pub(crate) fn wire_custom_commands_with_global_dir(
    dispatcher: &mut shadow_commands::CommandDispatcher,
    cwd: &std::path::Path,
    trusted: bool,
    lua_commands: &[shadow_lua::LuaCommandBinding],
    global_dir: Option<&std::path::Path>,
) -> (Vec<(String, u64)>, Vec<String>) {
    let (payloads, mut warnings) = scan_command_markdown_payloads(global_dir, cwd, trusted);
    // The fingerprint baseline counts the LIVE table, not the attempted
    // files (REQ-SHADOW-043-CONFIG): a refused name never fingerprints, so
    // the `/reload` diff against the same scan shape can never phantom.
    let mut registered: Vec<shadow_commands::MarkdownCommand> = Vec::new();
    for command in payloads {
        // A live MCP prompt route is refused at the table (the one name
        // class only the dispatcher can see): the prompt keeps its network
        // expansion route, the file stays out of the table AND the
        // baseline. At boot no prompt has landed yet; the landing side's
        // skip-first-wins guard covers that ordering instead.
        if matches!(
            dispatcher.get(&command.name),
            Some(shadow_commands::Command::McpPrompt { .. })
        ) {
            warnings.push(format!(
                "custom command `/{}` not registered (an MCP prompt route owns that name)",
                command.name
            ));
            continue;
        }
        dispatcher.register(
            &command.name,
            shadow_commands::Command::Markdown {
                body: command.body.clone(),
                description: command.description.clone(),
            },
        );
        registered.push(command);
    }
    let fingerprints = command_fingerprints(&registered);
    // The Lua bindings register LAST (the script's explicit registration
    // wins over file-derived commands).
    for binding in lua_commands {
        if let Some(reason) = shadow_commands::invalid_command_name_reason(&binding.name) {
            warnings.push(format!(
                "lua command `/{}` from {} not registered ({reason})",
                binding.name,
                binding.script.display()
            ));
            continue;
        }
        if matches!(
            dispatcher.get(&binding.name),
            Some(shadow_commands::Command::Builtin(_))
        ) {
            warnings.push(format!(
                "lua command `/{}` from {} not registered (a built-in owns that name)",
                binding.name,
                binding.script.display()
            ));
            continue;
        }
        if matches!(
            dispatcher.get(&binding.name),
            Some(shadow_commands::Command::McpPrompt { .. })
        ) {
            warnings.push(format!(
                "lua command `/{}` from {} not registered (an MCP prompt route owns that name)",
                binding.name,
                binding.script.display()
            ));
            continue;
        }
        if dispatcher.get(&binding.name).is_some() {
            warnings.push(format!(
                "lua command `/{}` from {} replaced an earlier custom command",
                binding.name,
                binding.script.display()
            ));
        }
        dispatcher.register(&binding.name, shadow_commands::Command::lua(binding));
    }
    (fingerprints, warnings)
}

/// The unconsumed-command diagnostic for the faces without a command
/// dispatcher (run/rpc/serve): one line per SCRIPT carrying the real
/// registered count — never one line per binding with a hard-coded 1
/// (a script registering three commands reports "3", once).
pub(crate) fn unconsumed_lua_command_warnings(load: &shadow_lua::UserToolsLoad) -> Vec<String> {
    let mut per_script: std::collections::BTreeMap<&std::path::Path, usize> =
        std::collections::BTreeMap::new();
    for binding in &load.commands {
        *per_script.entry(binding.script.as_path()).or_insert(0) += 1;
    }
    per_script
        .into_iter()
        .flat_map(|(script, total)| {
            shadow_lua::unconsumed_registration_warnings(script, total, 0, 0, 0)
        })
        .collect()
}

/// Prints the unconsumed-command diagnostics (the stderr sink the headless
/// faces share).
pub(crate) fn warn_unconsumed_lua_commands(load: &shadow_lua::UserToolsLoad) {
    for warning in unconsumed_lua_command_warnings(load) {
        crate::err_out(format!("shadow: warning: {warning}"));
    }
}

/// Resolves the Lua hook bindings into registry-ready hook specs
/// (REQ-SHADOW-043-CLI): the event name resolves through the shared hook
/// vocabulary; an unknown name is a loud warning naming the script and the
/// event, and that hook never enters the registry.
pub(crate) fn lua_hook_specs(
    load: &shadow_lua::UserToolsLoad,
) -> (Vec<shadow_hooks::HookSpec>, Vec<String>) {
    let mut specs = Vec::new();
    let mut warnings = Vec::new();
    for binding in &load.hooks {
        match shadow_hooks::HookEvent::from_str(&binding.event) {
            Ok(event) => {
                // A fail-closed declaration on a face with no veto lever is
                // ink: `apply_decision` can only turn a failure into a Block,
                // and a face that cannot block discards it. Say so — silently
                // accepting it hands the operator a guard they believe is
                // closed while it still fails open.
                if !shadow_hooks::allowed_decisions(event).can_block {
                    let label = binding.operator_label();
                    if binding.failure == shadow_hooks::FailurePolicy::FailedAbort {
                        warnings.push(format!(
                            "{}: hook `{label}` declares failure = \"block\" but {} has no \
                             veto; a failure will not block",
                            binding.script.display(),
                            event.as_str()
                        ));
                    }
                    if binding.on_timeout == shadow_hooks::TimeoutPolicy::Block {
                        warnings.push(format!(
                            "{}: hook `{label}` declares on_timeout = \"block\" but {} has no \
                             veto; a timeout will not block",
                            binding.script.display(),
                            event.as_str()
                        ));
                    }
                }
                let callable = shadow_lua::LuaHookCallable::new(
                    Arc::clone(&binding.sandbox),
                    Arc::clone(&binding.function),
                );
                specs.push(
                    shadow_hooks::HookSpec::new(
                        event,
                        shadow_hooks::HookCommand::Lua(Arc::new(callable)),
                    )
                    .labeled(binding.operator_label())
                    .failure(binding.failure)
                    .on_timeout(binding.on_timeout),
                );
            }
            Err(error) => {
                warnings.push(format!(
                    "{}: hook not registered ({error})",
                    binding.script.display()
                ));
            }
        }
    }
    (specs, warnings)
}

/// Discovers custom agent definitions (contract 164 review fixes F2+F4) and
/// bridges them into `task` spawn specs for the assembly. Two gates ride
/// the 159/171 trust-family semantics EXACTLY: the global
/// `~/.shadow/agents/` tier is the operator's own domain and loads
/// regardless of project trust; the project `.shadow/agents/` tier loads
/// ONLY for trusted projects (`trusted=false` skips the source entirely —
/// a definition configures child permission gating, which the project layer
/// is otherwise forbidden to set). Precedence follows contract 018's
/// library semantics: `Project` outranks `User`, so the PROJECT definition
/// wins a cross-layer name conflict, silently shadowing the global one
/// (the project-first direction skills discovery, the lua tool pass and
/// the config layer merge follow). The built-in
/// `general-purpose` spec is reserved — a colliding definition is skipped
/// with a startup warning; a parse failure warns and skips that file only.
///
/// Contract 207: Minimal skips the directory sources entirely — the loader
/// is never constructed, so zero agent definitions load and no parse warning
/// can exist. Derivation itself stays structurally impossible: the `task`
/// tool sits outside the Minimal core six (contract 206), so a spawn request
/// is an unknown-tool error.
pub(crate) fn discover_agent_specs_for_profile(
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
    trusted: bool,
    startup_profile: shadow_protocol::StartupProfile,
) -> (Vec<shadow_core::subagent::SubagentSpec>, Vec<String>) {
    let rescan = discover_agent_specs_typed(cwd, global_dir, trusted, startup_profile);
    let mut warnings = rescan
        .errors
        .into_iter()
        .map(|error| format!("agent definition: {error}"))
        .collect::<Vec<_>>();
    for name in rescan.reserved_skips {
        warnings.push(format!(
            "agent `{name}` ignored (the built-in spec owns that name)"
        ));
    }
    (rescan.specs, warnings)
}

/// The typed agent rescan (contract 228, 2026-10-02 review fix): the
/// discovery facts split into PARSE/load failures (`errors` — a non-empty
/// vec rejects the reload class) and reserved-name skips
/// (`reserved_skips` — persistent boot conditions, never a rejection), so
/// the reload face never re-derives control flow from display-text
/// matching.
pub(crate) struct AgentsRescan {
    /// The bridged spawnable specs (customs only — discovery never yields
    /// the reserved built-in default name).
    pub specs: Vec<shadow_core::subagent::SubagentSpec>,
    /// Parse / load failures (the class-rejection channel).
    pub errors: Vec<String>,
    /// Reserved-name skips (observability only).
    pub reserved_skips: Vec<String>,
}

/// [`discover_agent_specs_for_profile`] with the diagnostics kept typed.
pub(crate) fn discover_agent_specs_typed(
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
    trusted: bool,
    startup_profile: shadow_protocol::StartupProfile,
) -> AgentsRescan {
    if startup_profile.is_minimal() {
        return AgentsRescan {
            specs: Vec::new(),
            errors: Vec::new(),
            reserved_skips: Vec::new(),
        };
    }
    let mut loader = shadow_agents::AgentLoader::new();
    if let Some(global) = global_dir {
        loader = loader.with_source(global, shadow_agents::AgentPriority::User);
    }
    if trusted {
        loader = loader.with_source(
            cwd.join(".shadow").join("agents"),
            shadow_agents::AgentPriority::Project,
        );
    }
    let (registry, errors) = loader.load();
    let reserved = [shadow_core::subagent::DEFAULT_SUBAGENT_NAME];
    let mut specs = Vec::new();
    let skipped = shadow_core::subagent::merge_agent_specs(&mut specs, &registry, &reserved);
    AgentsRescan {
        specs,
        errors: errors.into_iter().collect(),
        reserved_skips: skipped,
    }
}

/// Emits the contract-164 discovery warnings to stderr (the startup
/// diagnostics face — kept separate from [`discover_agent_specs`] so the
/// discovery result stays testable without capturing stderr).
pub(crate) fn report_agent_spec_warnings(warnings: &[String]) {
    for warning in warnings {
        crate::err_out(format!("shadow: warning: {warning}"));
    }
}

/// Names every definition tool entry that matches no registered tool
/// (agents audit AG-3): the child's admission check is pure string
/// equality, so a typo in `tools` used to leave the child with zero tools
/// and a typo in `disallowedTools` silently un-denied a tool — nothing on
/// the startup or spawn face said so. Runs at the assembly point where the
/// FINAL registry (built-ins, lua, MCP) is known, so dynamically registered
/// tools never false-positive.
pub(crate) fn agent_tool_warnings(
    specs: &[shadow_core::subagent::SubagentSpec],
    registry: &shadow_core::toolkit::ToolRegistry,
) -> Vec<String> {
    let registered: std::collections::BTreeSet<String> = registry.names().into_iter().collect();
    let mut warnings = Vec::new();
    for spec in specs {
        for tool in &spec.allowed_tools {
            if !registered.contains(tool) {
                warnings.push(format!(
                    "agent `{}`: tools entry `{tool}` matches no registered tool — the child \
                     would have no such tool",
                    spec.name
                ));
            }
        }
        for tool in &spec.disallowed_tools {
            if !registered.contains(tool) {
                warnings.push(format!(
                    "agent `{}`: disallowedTools entry `{tool}` matches no registered tool — \
                     nothing is denied by it",
                    spec.name
                ));
            }
        }
    }
    warnings
}

/// Reports the AG-3 tool-name warnings for one assembly point — the three
/// synchronous faces (run / rpc / serve) where the registry is FINAL at the
/// call (their MCP wiring is an awaited aggregate before this point). The
/// interactive face must NOT call this at assembly: its registry only
/// becomes final once the background MCP handshakes land (contract 186), so
/// the check there defers to the landing arm and rides the timeline.
pub(crate) fn report_agent_tool_warnings(
    specs: &[shadow_core::subagent::SubagentSpec],
    registry: &shadow_core::toolkit::ToolRegistry,
) {
    report_agent_spec_warnings(&agent_tool_warnings(specs, registry));
}

/// Returns the first hook-section diagnostic (naming the event and the
/// [`apply_hooks`] under an explicit startup profile (contract 207): the
/// section is still RESOLVED under Minimal (a misconfigured hook section
/// keeps failing the startup through the same precheck discipline), then
/// the assembled registry is hard-disabled — the zero-execution equivalent
/// face of `HookRegistry::disable_all`, so every `HookEvent` dispatch is a
/// no-op without a second hook mechanism.
pub(crate) fn apply_hooks_for_profile(
    agent: &mut shadow_core::agent::AgentLoop,
    wired_context: &std::sync::Arc<shadow_core::toolkit::ToolContext>,
    config: Option<&shadow_config::Config>,
    startup_profile: shadow_protocol::StartupProfile,
    reload_producer: bool,
    lua_hooks: &[shadow_hooks::HookSpec],
) -> Result<(), String> {
    let entries = shadow_config::hooks_from_config(config)?;
    // The harvest-chain gate (REQ-SHADOW-042-CORE/CONFIG): the apply face
    // only ARMS the switch. The session-env root itself is derived lazily
    // from the CURRENT session id at first Bash/hook dispatch (see
    // `ToolContext::session_env_dir_snapshot`) — the id does not exist yet
    // at this point on the run/interactive/serve faces, and the fork sites
    // (`/clear` / `/rewind` / `/resume`) re-point it later, so an eagerly
    // created directory would either never appear or outlive its session.
    wired_context.set_session_env_enabled(shadow_config::hooks_session_env_enabled(config));
    // The 228 contract retired the config_change REJECTION globally, but the
    // producer exists only in the session faces that run the reload apply
    // (interactive / rpc). A producer-less face would load the section and
    // never fire it — the exact silent-dead-config harm the 184 F2 rejection
    // existed to prevent — so those faces surface a startup warning instead
    // (observability without reverting the acceptance).
    if !reload_producer {
        for entry in &entries {
            if entry.event == "config_change" {
                err_out(
                    "shadow: warning: a `config_change` hook will not fire in this mode; \
                     it only fires from `/reload` in interactive or rpc sessions",
                );
                break;
            }
        }
    }
    // The empty short-circuit predates the Lua bridge (contract 163 shape)
    // and used to strand a project that ships ONLY a lua hook (the
    // code-quality plugin shape): no `[hooks.*]` section meant the runner
    // was never built, so the lua specs — already validated upstream — never
    // armed. Arm whenever EITHER channel has content.
    if entries.is_empty() && lua_hooks.is_empty() {
        return Ok(());
    }
    let vault = config
        .and_then(shadow_config::Config::vault_source)
        .cloned();
    let runner = build_hook_runner(&entries, wired_context, startup_profile, vault, lua_hooks);
    agent.enable_hooks(runner);
    Ok(())
}

/// Mirrors the startup-configured effort into the session identity faces
/// (REQ-SHADOW-042-CORE/HOOKS): [`resolve_effort`] already reaches the
/// provider constructor, but that path alone left the effort latch and the
/// shared cell empty — Bash and hook children exported no `SHADOW_EFFORT`
/// even though the session ran at the configured level, until the first
/// `/effort` flip. This drives the SAME value through `set_effort`, the one
/// write that fills provider, latch and cell together. The default tier
/// resolves to `None` (unset ≡ medium by contract 135) and exports no key.
pub(crate) fn apply_startup_effort(
    agent: &shadow_core::agent::AgentLoop,
    config: Option<&shadow_config::Config>,
) -> Result<(), String> {
    if let Some(effort) = resolve_effort(config)? {
        agent.set_effort(effort);
    }
    Ok(())
}

/// Builds the hook runner from resolved entries (contract 228 extraction):
/// the startup face and the reload face build through this one body, so a
/// re-armed registry can never drift from the boot-built shape (same
/// bridge, same Minimal disable). An empty registry still returns a runner
/// — the swap face stores `None` for it (the same bypass `enable_hooks`
/// installs).
pub(crate) fn build_hook_runner(
    entries: &[shadow_config::HookEntry],
    wired_context: &shadow_core::toolkit::ToolContext,
    startup_profile: shadow_protocol::StartupProfile,
    vault: Option<Arc<dyn shadow_config::VaultSource>>,
    lua_hooks: &[shadow_hooks::HookSpec],
) -> shadow_hooks::HookRunner {
    let mut registry = shadow_hooks::HookRegistry::new();
    for entry in entries {
        registry.add(shadow_hooks::Hook::new(hook_from_entry(entry)));
    }
    // REQ-SHADOW-043-CLI: the Lua hook bridge rides the SAME registry — one
    // queue, registration order, exactly the 同序 semantics the Lua channel
    // always claimed. The specs arrive pre-resolved (unknown event names
    // were refused at the bridge with a named warning).
    for spec in lua_hooks {
        registry.add(shadow_hooks::Hook::new(spec.clone()));
    }
    if startup_profile.is_minimal() {
        registry.disable_all(true);
    }
    // REQ-SHADOW-DEBUG: the runner shares the session sink the tool context
    // already holds, so hook duration/decision rows land in the same log.
    let mut runner = shadow_hooks::HookRunner::new(Arc::new(registry))
        .with_debug_sink(std::sync::Arc::clone(wired_context.debug()));
    if let Some(subagent) = wired_context.subagent().cloned() {
        runner = runner.with_agent_runner(Arc::new(HookSubagentBridge { subagent }));
    }
    if let Some(source) = vault {
        runner = runner.with_vault(Arc::new(HookVaultAdapter(source)));
    }
    runner
}

/// Bridges the config-installed vault source into the hook dispatch face.
/// The hooks crate owns its own resolver trait (the dependency direction
/// config → hooks forbids sharing one trait), so the production wiring
/// adapts rather than leaks either type across the boundary.
#[derive(Debug)]
struct HookVaultAdapter(Arc<dyn shadow_config::VaultSource>);

impl shadow_hooks::VaultResolver for HookVaultAdapter {
    fn resolve(&self, reference: &shadow_vault::VaultReference) -> Result<String, String> {
        self.0.resolve(reference)
    }
}

/// Bridges the config-installed vault source into the lua sandbox face
/// (the lua crate owns its own resolver trait — same isolation as hooks).
#[derive(Debug)]
struct LuaVaultAdapter(Arc<dyn shadow_config::VaultSource>);

impl shadow_lua::VaultResolver for LuaVaultAdapter {
    fn resolve(&self, reference: &shadow_vault::VaultReference) -> Result<String, String> {
        self.0.resolve(reference)
    }
}

/// Bridges the production subagent runtime into the hook runner's
/// [`shadow_hooks::AgentHookRunner`] slot (contract 163 review fix F2):
/// an `agent` hook spawn runs through the SAME `SubagentRunner` the `task`
/// tool uses, so the form is production-runnable and its lifecycle events
/// flow through the runner's own event sink.
#[derive(Debug)]
struct HookSubagentBridge {
    subagent: Arc<dyn shadow_core::toolkit::SubagentRunner>,
}

impl shadow_hooks::AgentHookRunner for HookSubagentBridge {
    fn spawn(&self, name: &str, prompt: &str) -> Result<String, String> {
        // The hook runner is sync-facing; the subagent runner is async.
        // Bridge with a current-thread block on a fresh single-thread
        // runtime — a hook spawn must not assume an ambient tokio context,
        // and blocking the calling task for a bounded subagent run is the
        // documented contract-013 sync `agent` form semantics.
        let subagent = Arc::clone(&self.subagent);
        let name = name.to_owned();
        let prompt = prompt.to_owned();
        tokio::task::block_in_place(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("hook agent runtime: {e}"))?
                .block_on(async move {
                    let payload = serde_json::json!({ "agent": name, "prompt": prompt });
                    subagent
                        .run(None, &payload.to_string(), false)
                        .await
                        .map(|id| {
                            let _ = id;
                            name.clone()
                        })
                        .map_err(|e| e.to_string())
                })
        })
    }
}

/// Converts one resolved hook configuration into its registry spec
/// (contract 163, 163 review fix F1/F8). Both shell STRING forms
/// (`command` / `prompt`) go through `HookCommand::shell` — the platform
/// branch lives there in exactly one place (F10: the former local
/// `hook_shell_argv` copy deleted). `on_timeout` maps the config knob to
/// the hooks-library timeout policy (F8).
fn hook_from_entry(entry: &shadow_config::HookEntry) -> shadow_hooks::HookSpec {
    let command = match &entry.command {
        shadow_config::HookCommandDeclaration::Shell(line) => {
            shadow_hooks::HookCommand::shell(line)
        }
        shadow_config::HookCommandDeclaration::Prompt(line) => {
            shadow_hooks::HookCommand::Prompt(shadow_hooks::HookCommand::shell_argv(line))
        }
        shadow_config::HookCommandDeclaration::Http {
            url,
            method,
            headers,
        } => shadow_hooks::HookCommand::Http(shadow_hooks::HttpHook {
            url: url.clone(),
            method: method.clone().unwrap_or_else(|| "GET".to_owned()),
            headers: headers.clone(),
            body: None,
        }),
        shadow_config::HookCommandDeclaration::Agent { name, prompt } => {
            shadow_hooks::HookCommand::Agent {
                name: name.clone(),
                prompt: prompt.clone(),
            }
        }
    };
    let failure = match entry.failure_policy {
        shadow_config::HookFailurePolicy::Continue => shadow_hooks::FailurePolicy::FailedContinue,
        shadow_config::HookFailurePolicy::Block => shadow_hooks::FailurePolicy::FailedAbort,
    };
    let on_timeout = match entry.on_timeout {
        shadow_config::HookTimeoutPolicy::Pass => shadow_hooks::TimeoutPolicy::Pass,
        shadow_config::HookTimeoutPolicy::Block => shadow_hooks::TimeoutPolicy::Block,
    };
    // The event name is validated at resolution time by the SAME
    // `HookEvent::from_str` inside `shadow_config::resolve_hook_entry`, so
    // this parse cannot fail: what this re-arm documents is the cross-crate
    // invariant (config-side validation is the single gate). A divergence
    // here would be a version-skew bug, not user input — it panics rather
    // than silently re-labeling the hook entry.
    let Ok(event) = shadow_hooks::HookEvent::from_str(&entry.event) else {
        unreachable!("hooks_from_config validated the event name");
    };
    let mut spec = shadow_hooks::HookSpec::new(event, command)
        .timeout(std::time::Duration::from_millis(entry.timeout_ms))
        .failure(failure)
        .on_timeout(on_timeout)
        .with_env_vars(
            entry
                .env
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        )
        // An operator-set `name` becomes the label, because the label IS the
        // operator-facing identity on every surface. The `hooks.<event>`
        // path stays the fallback for unnamed hooks: it is what audit
        // assertions and replayed sessions already carry, and it remains
        // meaningful (the event is in the row either way).
        .labeled(
            entry
                .name
                .clone()
                .unwrap_or_else(|| format!("hooks.{}", entry.event)),
        );
    // Contract 013 review fix: the config `mode` key reaches the registry —
    // `async` parks the run in the background task registry (fire-and-
    // forget), `sync` (default) keeps the awaited dispatch, and
    // `asyncrewake` (REQ-SHADOW-041) additionally arms the completion-notice
    // channel the host drains at its own boundaries.
    if entry.mode == shadow_config::HookEntryMode::Async {
        spec = spec.mode(shadow_hooks::HookMode::Async);
    }
    if entry.mode == shadow_config::HookEntryMode::AsyncRewake {
        spec = spec.mode(shadow_hooks::HookMode::AsyncRewake);
    }
    if let Some(matcher) = &entry.matcher {
        spec = spec.matching(matcher.clone());
    }
    spec
}

/// Converts the shared resolved limits into the boundary set every child
/// loop inherits (shadow-148): one mapping, defined once next to the
/// assembly glue so no entry point re-derives it field by field.
pub(crate) fn child_boundary_from(
    limits: &shadow_config::SessionLimits,
) -> shadow_core::subagent::ChildBoundary {
    shadow_core::subagent::ChildBoundary {
        context_window: Some(limits.context_window),
        max_output_tokens: limits.max_output_tokens,
        // Contract 208: children take their whole-run clock from the
        // DEDICATED `[agent] subagent_turn_timeout_secs` key — the parent
        // turn's `[agent] turn_timeout_secs` no longer doubles as the
        // child's model-latency budget (default None = unbounded).
        turn_timeout: limits.subagent_turn_timeout,
        // The mid-stream retry budget (contract 216) is a SESSION limit,
        // not a parent-loop-only face: a delegation otherwise healed a
        // stalled stream on the loop's built-in default while the
        // operator's `provider.<active>.stream_max_retries` never reached
        // it. `resolve_session_limits` resolved it once for the session;
        // the same value now rides every child loop.
        stream_max_retries: Some(limits.stream_max_retries),
    }
}

/// Reads the optional `tools.bash.command_prefix` string (contract 129).
/// Type-aware like [`ssh_string`] (contract 125 R7): a key present with a
/// non-string value is reported to stderr instead of being silently
/// treated as unset — a mistyped prefix must never be conflated with a
/// missing one. An empty string means unset (equals the default
/// no-prefix behavior).
fn bash_command_prefix_from_config(config: &shadow_config::Config) -> Option<String> {
    match config.get("tools.bash.command_prefix") {
        None => None,
        Some(toml::Value::String(prefix)) if prefix.is_empty() => None,
        Some(toml::Value::String(prefix)) => Some(prefix.clone()),
        Some(other) => {
            err_out(format!(
                "shadow: ignoring `tools.bash.command_prefix`: expected a string, got `{other}`"
            ));
            None
        }
    }
}

/// Resolves the optional `[ssh]` section (`host` / `user` / `port` /
/// `key_path` / `agent`) into the tool-context endpoint (contract 121).
/// The classified error taxonomy (contract 125) distinguishes absent /
/// incomplete / invalid: an incomplete target must never fall through to
/// confusing connect failures downstream, and an invalid value must never
/// silently fall back to a default.
fn ssh_endpoint_from_config(
    config: &shadow_config::Config,
) -> Result<shadow_core::toolkit::SshEndpoint, shadow_core::toolkit::SshConfigError> {
    if config.get("ssh").is_none() {
        return Err(shadow_core::toolkit::SshConfigError::Unconfigured);
    }
    // Type-aware string access (contract 125 R7): a key that exists with a
    // non-string value is Invalid — never conflated with a missing key.
    let host = match ssh_string(config, "ssh.host", "host")? {
        Some(host) if !host.is_empty() => host.to_owned(),
        _ => return Err(shadow_core::toolkit::SshConfigError::Incomplete("host")),
    };
    let user = match ssh_string(config, "ssh.user", "user")? {
        Some(user) if !user.is_empty() => user.to_owned(),
        _ => return Err(shadow_core::toolkit::SshConfigError::Incomplete("user")),
    };
    let port = match config.get("ssh.port") {
        None => 22,
        Some(toml::Value::Integer(port)) if (1..=65535).contains(port) => *port as u16,
        Some(other) => {
            return Err(shadow_core::toolkit::SshConfigError::Invalid {
                key: "port",
                expectation: "an integer in 1..=65535",
                value: other.to_string(),
            });
        }
    };
    let key_path = if config
        .get("ssh.agent")
        .is_some_and(|value| !matches!(value, toml::Value::Boolean(_)))
    {
        // Batch 4c2 (third-party review SS-N6): `ssh.agent = "yes"` (or any
        // non-boolean) used to silently read as false through
        // `get_bool().unwrap_or(false)` — against the 125 strict-type
        // discipline the sibling keys (port, keepalive) already follow.
        return Err(shadow_core::toolkit::SshConfigError::Invalid {
            key: "agent",
            expectation: "a boolean",
            value: config.get("ssh.agent").expect("checked above").to_string(),
        });
    } else if config.get_bool("ssh.agent").unwrap_or(false) {
        None
    } else {
        resolve_ssh_key_path(config)?
    };

    // SS-N8 (2026-10-05 批3c修订): the optional keepalive face — an absent
    // or non-positive integer keeps the no-keepalive default; a positive
    // value reaches the transport as a seconds interval.
    let keepalive_interval = match config.get("ssh.keepalive_secs") {
        None => None,
        Some(toml::Value::Integer(secs)) if *secs > 0 => {
            Some(std::time::Duration::from_secs(*secs as u64))
        }
        Some(other) => {
            return Err(shadow_core::toolkit::SshConfigError::Invalid {
                key: "keepalive_secs",
                expectation: "a positive integer (seconds)",
                value: other.to_string(),
            });
        }
    };
    // REQ-SHADOW-040-SSH: `ssh.password` accepts ONLY a `vault://`
    // reference, resolved here through the config-installed vault source.
    // A plaintext password (or any non-reference value) is a classified
    // config error whose text never carries the value.
    let password = match config.get("ssh.password") {
        None => None,
        Some(value) => {
            let Some(text) = value.as_str() else {
                return Err(shadow_core::toolkit::SshConfigError::Invalid {
                    key: "password",
                    expectation: "a vault:// reference (plaintext passwords are refused)",
                    value: "a non-string value (withheld)".to_owned(),
                });
            };
            let reference = shadow_vault::VaultReference::parse(text.trim()).ok_or(
                shadow_core::toolkit::SshConfigError::Invalid {
                    key: "password",
                    expectation: "a vault:// reference (plaintext passwords are refused)",
                    value: "a non-reference value (withheld)".to_owned(),
                },
            )?;
            let resolved = config
                .vault_source()
                .ok_or(shadow_core::toolkit::SshConfigError::Invalid {
                    key: "password",
                    expectation: "an unlocked vault (no vault source installed)",
                    value: format!("vault reference `{reference}`"),
                })?
                .resolve(&reference)
                .map_err(|error| shadow_core::toolkit::SshConfigError::Invalid {
                    key: "password",
                    expectation: "the vault entry to resolve",
                    value: format!("vault reference `{reference}` — {error}"),
                })?;
            Some(Zeroizing::new(resolved))
        }
    };
    Ok(shadow_core::toolkit::SshEndpoint {
        host,
        user,
        port,
        key_path,
        password,
        keepalive_interval,
    })
}

/// Reads an `[ssh]` string key with type awareness (contract 125 R7): a
/// key that exists with a non-string value is `Invalid` — never silently
/// treated as unset (which would silently degrade to agent auth) and never
/// conflated with a missing key. `key` is the dotted lookup path;
/// `display` is the user-visible key name in the error message.
fn ssh_string<'a>(
    config: &'a shadow_config::Config,
    key: &'static str,
    display: &'static str,
) -> Result<Option<&'a str>, shadow_core::toolkit::SshConfigError> {
    match config.get(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value)),
        Some(other) => Err(shadow_core::toolkit::SshConfigError::Invalid {
            key: display,
            expectation: "a string",
            value: other.to_string(),
        }),
    }
}

/// Resolves `ssh.key_path` against the config-system path convention
/// (contract 125): `~` expands to the home directory (a bare `~` to the
/// home itself; a `~user/` prefix is unsupported and invalid), absolute
/// paths pass through, and a relative path anchors on the main
/// configuration file's directory (the same anchor `include` resolution
/// uses) — never the process CWD. An empty value means unset (SSH-agent
/// auth).
fn resolve_ssh_key_path(
    config: &shadow_config::Config,
) -> Result<Option<std::path::PathBuf>, shadow_core::toolkit::SshConfigError> {
    let Some(raw) = ssh_string(config, "ssh.key_path", "key_path")? else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    if raw == "~" || raw.starts_with("~/") {
        let rest = raw.strip_prefix("~/").unwrap_or("");
        return config
            .home_dir()
            .map(|home| Some(home.join(rest)))
            .ok_or_else(|| shadow_core::toolkit::SshConfigError::Invalid {
                key: "key_path",
                expectation: "resolvable against the home directory",
                value: raw.to_owned(),
            });
    }
    if raw.starts_with('~') {
        return Err(shadow_core::toolkit::SshConfigError::Invalid {
            key: "key_path",
            expectation: "a plain ~ or ~/ path (the ~user/ form is not supported)",
            value: raw.to_owned(),
        });
    }
    let path = std::path::Path::new(raw);
    if path.is_absolute() {
        return Ok(Some(path.to_path_buf()));
    }
    match config.main_config_dir() {
        Some(dir) => Ok(Some(dir.join(raw))),
        None => Err(shadow_core::toolkit::SshConfigError::Invalid {
            key: "key_path",
            expectation: "an absolute path, a ~-prefixed path, or resolvable against the main \
                          config directory",
            value: raw.to_owned(),
        }),
    }
}

/// The session summary path for a session id — the SINGLE derivation shared
/// by the auto-compaction wiring and the explicit /compact command (contract
/// 110: the CLI derives the round inputs at its assembly point instead of
/// leaving them defaulted).
pub(crate) fn session_summary_path_for(session_id: &str) -> std::path::PathBuf {
    std::path::Path::new(".shadow")
        .join("sessions")
        .join(format!("{session_id}.summary.md"))
}

/// Attaches the compaction round inputs once the session identity is known
/// (contract 110): `file_state` rebuilt from the session's events (spilled
/// tool results) and the session summary path when the disk summary exists.
/// The agent itself was assembled by
/// [`shadow_core::subagent::wire_runtime_capabilities`] (the single core
/// assembly point shared with the SDK). The events come from the resolve
/// path's SINGLE load — never a second `store.load` for the same session
/// (contract 118).
fn attach_resolved_compaction_inputs(
    agent: &mut AgentLoop,
    session_id: Option<&str>,
    events: Option<&[Event]>,
) {
    if let (Some(sid), Some(events)) = (session_id, events) {
        attach_compaction_inputs(agent, sid, events);
    }
}

pub(crate) fn attach_compaction_inputs(agent: &mut AgentLoop, session_id: &str, events: &[Event]) {
    let summary_path = session_summary_path_for(session_id);
    agent.set_compaction_inputs(
        shadow_core::compaction::file_state_from_events(events),
        summary_path.exists().then_some(summary_path),
    );
}

/// Loads the merged configuration for a CLI mode, wiring project trust
/// (contract 042): `with_project_trust` is called from the operator's trust
/// decision so the trust gate has a production caller and untrusted project
/// instructions stay stripped. Every mode (`run`, `rpc`, `config`, `doctor`,
/// `reload`) shares this assembly so the displayed config matches the one
/// execution uses (contract 048).
///
/// # Errors
///
/// Returns the configuration error (parse / include / I/O) for callers that
/// must surface it (config / doctor / reload).
/// The F5 precheck, ONE source for all four entry modes (contract 184 F5
/// revision): loads the config as a HARD error — a broken TOML is the
/// operator's config problem and must name its file, never collapse to a
/// default that the provider then masks with "no API key" — and resolves
/// the hook section before any provider construction.
pub(crate) fn precheck_hooks() -> Result<shadow_config::Config, String> {
    // The Err is BARE — every consumer face adds the single `shadow: `
    // prefix at its own single reporter. The prefix used to live HERE, and
    // every face that wraps the message again printed `shadow: shadow:`
    // (the interactive assembly and serve both did; 77ec1b2 review F-1/F-2).
    let config = load_config().map_err(|e| format!("config error: {e}"))?;
    shadow_config::hooks_from_config(Some(&config))?;
    // The vault source installs on the ONE shared assembly face, so every
    // entry mode (run/rpc/interactive/serve) resolves `vault://` references
    // through the same file-backed source (REQ-SHADOW-040-CLI).
    //
    // ORDER MATTERS: the proxy URL may itself be a `vault://` reference, and
    // the resolver is read off the config handed to the proxy builder.
    // Installing the source first is what makes such a configuration
    // resolvable at startup; the reverse order failed every one of them with
    // "no vault source installed".
    let project_root = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let config = crate::vault_cmd::install_vault_source(config, &project_root)?;
    // Contract 234: the proxy decision installs on the same shared assembly
    // face every entry mode passes through, BEFORE any provider or MCP client
    // is built. A malformed proxy is a startup error (the type-strict
    // discipline): silently falling back to direct would bypass the
    // operator's egress policy.
    let proxy = shadow_config::proxy_plan_from_config(Some(&config))?;
    if let Some(plan) = &proxy {
        crate::err_out(format!("shadow: {}", plan.report_line()));
    }
    shadow_protocol::proxy::install_plan(proxy);
    Ok(config)
}

/// The operator's baseline source as resolved at startup
/// (REQ-SHADOW-056). Resolution happens ONCE per session so the four CLI
/// modes and the SDK cannot disagree about which text is in force.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CustomBaseline {
    /// The already-NORMALIZED text, or `None` when the bundled asset applies.
    pub(crate) text: Option<String>,
    /// Startup warnings to surface (placeholder repairs). Empty when the
    /// baseline was clean or no baseline was supplied.
    pub(crate) warnings: Vec<String>,
}

/// Resolves the operator baseline from the CLI flags and the `[prompt]`
/// config section (REQ-SHADOW-056).
///
/// Precedence is CLI flag, then `[prompt]`, then the bundled asset — the
/// first source that supplies text wins and no two texts are ever mixed.
/// Two CLI sources at once is a usage error: `--system-prompt` carries the
/// whole baseline inline and `--system-prompt-file` names the whole
/// baseline on disk, so "both" has no meaning the harness could pick for the
/// operator.
///
/// # Errors
///
/// Returns the message for a usage error (the caller maps it to exit code 2):
/// both CLI sources given, a file that cannot be read, or a `[prompt]`
/// resolution failure (absolute path, escape, no anchor).
pub(crate) fn resolve_custom_baseline(
    inline: Option<&str>,
    file: Option<&std::path::Path>,
    config: Option<&shadow_config::Config>,
) -> Result<CustomBaseline, String> {
    if inline.is_some() && file.is_some() {
        return Err(
            "--system-prompt and --system-prompt-file are mutually exclusive (choose one)"
                .to_owned(),
        );
    }
    let raw: Option<String> = if let Some(text) = inline {
        Some(text.to_owned())
    } else if let Some(path) = file {
        Some(read_baseline_file(path)?)
    } else if let Some(text) = config.and_then(shadow_config::Config::prompt_baseline) {
        Some(text.to_owned())
    } else if let Some(path) = shadow_config::resolve_prompt_baseline_file(config)? {
        Some(read_baseline_file(&path)?)
    } else {
        None
    };
    let Some(raw) = raw else {
        return Ok(CustomBaseline::default());
    };
    let normalized = shadow_core::prompt::normalize_custom_baseline(&raw);
    Ok(CustomBaseline {
        text: Some(normalized.text),
        warnings: normalized.warnings,
    })
}

/// Reads a baseline file as UTF-8, with a bounded size.
///
/// The cap exists because the file becomes the session's stable prefix: a
/// multi-megabyte baseline would be re-sent on every request. 256 KiB is far
/// above any human-written baseline and far below anything that could wedge a
/// request.
///
/// The bound must hold for the BYTES READ, not just for the length the
/// metadata advertised: `metadata().len()` is `0` for a FIFO and for
/// `/dev/zero`, so a stat-then-read shape leaves both unbounded (a FIFO
/// blocks until a writer closes, `/dev/zero` grows until the allocation
/// fails). The file type is therefore restricted to a regular file, and the
/// read itself is clamped by [`std::io::Read::take`] so an in-place growth
/// past the cap is refused instead of absorbed.
fn read_baseline_file(path: &std::path::Path) -> Result<String, String> {
    /// The largest baseline the harness accepts.
    const MAX_BASELINE_BYTES: u64 = 256 * 1024;
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    // A non-regular source (FIFO, character device, directory) has no
    // meaningful length and can stream forever — the cap could never fire.
    if !metadata.file_type().is_file() {
        return Err(format!(
            "{} is not a regular file; a baseline prompt must be a regular file",
            path.display()
        ));
    }
    if metadata.len() > MAX_BASELINE_BYTES {
        return Err(format!(
            "{} is {} bytes; a baseline prompt must stay under {} bytes",
            path.display(),
            metadata.len(),
            MAX_BASELINE_BYTES
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    // Read at most one byte past the cap so an over-long stream is DETECTED
    // rather than silently truncated into a partial baseline.
    let mut bytes = Vec::with_capacity(MAX_BASELINE_BYTES as usize + 1);
    file.take(MAX_BASELINE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_BASELINE_BYTES {
        return Err(format!(
            "{} grew past {} bytes while being read; a baseline prompt must stay under that cap",
            path.display(),
            MAX_BASELINE_BYTES
        ));
    }
    String::from_utf8(bytes)
        .map_err(|error| format!("cannot read {} as UTF-8: {error}", path.display()))
}

/// The config-shaped startup gates every entry face resolves BEFORE the
/// assembly (contract 139 discipline: the entry parses, the factory
/// re-arms through `gated_context`): `[tools]` limits and the `[features]`
/// switches. One gate for the four entries — the family's completeness
/// ("every entry lands, a missed face is next round's finding") is
/// structural instead of reviewer vigilance (77ec1b2 review F-8), and the
/// next gate member is a single-site addition. The Err is bare; each face
/// reports it through its own single reporter.
pub(crate) fn resolve_startup_config_gates(
    config: Option<&shadow_config::Config>,
) -> Result<(), String> {
    shadow_config::resolve_tool_limits(config)?;
    shadow_config::checkpointing_from_config(config)?;
    Ok(())
}

pub(crate) fn load_config() -> Result<shadow_config::Config, shadow_config::ConfigError> {
    load_config_for_dir(
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        crate::project_trusted_from_env(shadow_config::ConfigLoader::system().env().as_ref()),
    )
}

/// [`load_config`] over an EXPLICIT project directory (contract 228): the
/// reload face re-reads the config of the SESSION's cwd, never the
/// process's (a session started elsewhere would reload the wrong project —
/// the same TOCTOU/correctness seam the effort path retired a second
/// `load_config()` for).
pub(crate) fn load_config_for_dir(
    project_dir: std::path::PathBuf,
    trusted: bool,
) -> Result<shadow_config::Config, shadow_config::ConfigError> {
    let loader = shadow_config::ConfigLoader::system();
    let config = loader
        .with_project_dir(project_dir)
        .with_project_trust(trusted)
        .load()?;
    warn_stripped_security_keys(&config);
    Ok(config)
}

/// The startup warning for one stripped security key. A silently dropped
/// credential only surfaces downstream as "no API key configured", which
/// gives the operator nothing to act on — name the key, its source file,
/// and the layer-correct remedy. The cause differs BY LAYER (contract 042
/// operator report): the project layer is stripped unconditionally (trust
/// never re-admits it — the file travels in git for the whole team), while
/// the local layer is stripped only while the project is untrusted, so only
/// that layer's remedy is `SHADOW_TRUST_PROJECT=1`. Pointing an untrusted
/// project at the env var here sent the operator to a remedy that could
/// never take effect.
fn stripped_key_warning(violation: &shadow_config::SecurityViolation) -> String {
    let from = violation
        .path
        .as_ref()
        .map(|p| format!(" (from {})", p.display()))
        .unwrap_or_default();
    match violation.layer {
        shadow_config::Layer::Project => format!(
            "shadow: warning: security key `{}`{} ignored — the project layer \
             never carries security keys (it travels in git); move it to \
             .shadow.local/shadow.toml or the global layer",
            violation.key, from
        ),
        // Review round 2 (C2): the CF-7 env mid-path collision rides the
        // violations face too — the fallback arm's "untrusted project"
        // advice is factually wrong for it (the env layer is always
        // trusted, and the key may not even be a security key).
        shadow_config::Layer::Env => format!(
            "shadow: warning: environment variable collision at `{}`{} — two \
             SHADOW_* variables map to the same config path; the later one \
             was dropped (rename one variable)",
            violation.key, from
        ),
        _ => format!(
            "shadow: warning: security key `{}`{} ignored — this project is untrusted; \
             move it to the global layer or set SHADOW_TRUST_PROJECT=1",
            violation.key, from
        ),
    }
}

/// Collects the stripped-key warnings for a caller that owns the rendering
/// surface (the TUI pushes them as timeline notices; stderr writers print
/// them directly — contract 042).
pub(crate) fn stripped_key_warnings(config: &shadow_config::Config) -> Vec<String> {
    config
        .violations()
        .iter()
        .map(stripped_key_warning)
        .collect()
}

/// Prints the stripped-key warnings once per process (the interactive path
/// loads configuration more than once; its warnings ride `build_agent` to
/// the timeline instead — a stderr print inside the alternate screen is
/// lost, and the interactive path calls this only on the non-TUI fallback).
fn warn_stripped_security_keys(config: &shadow_config::Config) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    for warning in stripped_key_warnings(config) {
        crate::err_out(warning);
    }
}

/// Emits a structured failure for a `run` invocation: with `--json` a
/// `{"ok":false,...}` report on stdout (never a zero-byte stdout), otherwise
/// the diagnostic on stderr — every pre-turn failure path must report the same
/// way (contract 052). `pub(crate)` so the dispatch face's selection-class
/// refusal (bare `--resume` in run mode) rides this single reporter too.
pub(crate) fn fail(json: bool, message: &str, code: u8) -> ExitCode {
    if json {
        let report = serde_json::json!({ "ok": false, "error": message });
        crate::out(serde_json::to_string(&report).expect("report serializes"));
    } else {
        err_out(format!("shadow: {message}"));
    }
    ExitCode::from(code)
}

/// Resolves the sandbox gate for a run: `Ok(None)` = no sandbox configured,
/// `Ok(Some)` = initialized gate, `Err` = init failure that must exit
/// explicitly (contract 032: never silently degrade to an unsafe mode).
async fn sandbox_or_exit(
    config: Option<&shadow_config::Config>,
    additional_dirs: shadow_core::toolkit::AdditionalDirsSlot,
    json: bool,
    debug_sink: shadow_debug::SinkHandle,
) -> Result<Option<Arc<dyn shadow_core::toolkit::SandboxGate>>, ExitCode> {
    match crate::sandbox_gate(config, additional_dirs, debug_sink).await {
        Ok(sandbox) => Ok(sandbox),
        Err(e) => Err(fail(json, &e, 2)),
    }
}

/// Folds the profile every run-mode assembly gate consumes (contract 206
/// fix): a resume replays under its OWN header's profile — the resume-time
/// single source (contract 205; the `LoadedSession` doc and interactive's
/// fold state it) — while a fresh session keeps the LAUNCH profile. A
/// header read failure defers to the launch profile on purpose: the same
/// broken id resurfaces verbatim from [`resolve_session`]'s seed ("resume
/// failed: …", exit 1), so the fold invents no second failure face. The
/// fold runs at the top of `run`, before the assembly faces, because the
/// resume seed itself must stay AFTER the assembly (205 review F1's
/// lazy-dedup arming order).
pub(crate) fn effective_startup_profile(
    store: &shadow_rollout::SessionStore,
    resume: Option<&str>,
    launch: shadow_protocol::StartupProfile,
) -> shadow_protocol::StartupProfile {
    match resume {
        Some(id) => store
            .header(id)
            .map_or(launch, |header| header.startup_profile),
        None => launch,
    }
}

/// Resolves the session identity for a run: resume an existing session or
/// create a fresh one. Persistence is best-effort — a read-only cwd
/// downgrades to running without persistence instead of failing the turn.
/// The loaded events ride along (empty for a fresh session) so the
/// compaction-input attach reuses this SINGLE load instead of a second
/// `store.load` (contract 118). A fresh session records the LAUNCH profile
/// (contract 205) — the create arm runs only after the assembly
/// validations passed, so a classified startup failure leaves no session
/// file behind (205 review F3) — and a resume replays under its OWN
/// header's profile, the resume-time single source (folded upstream in
/// [`effective_startup_profile`], before the assembly faces).
#[allow(
    clippy::too_many_arguments,
    reason = "the resolution face threads the assembly inputs one-to-one (the 205 ordering discipline)"
)]
fn resolve_session(
    store: &shadow_rollout::SessionStore,
    agent: &mut AgentLoop,
    provider_model: &str,
    startup_profile: shadow_protocol::StartupProfile,
    resume: Option<&String>,
    persisted: &mut bool,
    json: bool,
    project_trusted: bool,
) -> Option<(String, Vec<Event>)> {
    // Contract 193 cleanup (2026-10-03): the startup auto-sweep rides the
    // resolution — the resume target (if any) is exempt, and the sweep
    // lands before the session file opens.
    crate::startup_gc_sweep(store, resume.map(String::as_str));
    match resume {
        // The resume seed reads the SAME store the create arm writes (the
        // caller passes the process store in production; tests pass a temp
        // one) — one store per resolution, no mixed roots.
        Some(id) => match seed_from_store(agent, id, store) {
            Ok(loaded) => {
                agent.set_turn_counter(loaded.last_turn);
                // Seed the compaction counter from the same loaded stream: a
                // continued session must never reuse a `compact-N` id a
                // previous run recorded (contract 117).
                agent.set_compact_counter(shadow_core::compaction::last_compact_index(
                    &loaded.events,
                ));
                // Contract 232: the additional set REPLACES into slot and
                // instruction layer under THIS assembly's trust stance
                // (2026-10-03 review F-1 — the recorded truth, never a
                // union); dropped roots surface as warnings (F-6).
                let warnings = crate::add_dir::restore_additional_dirs(
                    agent,
                    &loaded.events,
                    project_trusted,
                    true,
                );
                for line in &warnings {
                    err_out(format!("shadow: warning: {line}"));
                }
                Some((id.clone(), loaded.events))
            }
            Err(e) => {
                if json {
                    crate::out(
                        serde_json::to_string(&serde_json::json!({
                            "ok": false,
                            "error": format!("resume failed: {e}"),
                        }))
                        .expect("report serializes"),
                    );
                } else {
                    err_out(format!("shadow: resume failed: {e}"));
                }
                None
            }
        },
        None => match store.create(provider_model, startup_profile) {
            Ok(id) => Some((id, Vec::new())),
            Err(e) => {
                *persisted = false;
                err_out(format!(
                    "shadow: warning: session create failed (running without persistence): {e}"
                ));
                None
            }
        },
    }
}

/// Discovers the on-chain instruction files and renders the
/// `<project-context>` layer text (contract 159): the SINGLE production
/// discovery point — `run` / interactive / rpc all assemble through this
/// helper and none of them discovers privately. The walk covers the global
/// file plus the git-root→cwd chain; module-level (subdirectory) files are
/// lazy-channel material (contract 172), not this layer's scope. `trusted`
/// rides the config trust gate (008/042) unchanged: an untrusted project
/// never has its instruction files read.
pub(crate) fn discover_project_context(
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
    trusted: bool,
) -> Result<String, shadow_instructions::InstructionError> {
    let loader = match global_dir {
        Some(dir) => shadow_instructions::InstructionLoader::new(cwd, dir, trusted),
        // No home directory determinable on this platform/env: no globals,
        // chain only — never a cwd-relative stand-in for the operator's own
        // instruction store.
        None => shadow_instructions::InstructionLoader::without_global(cwd, trusted),
    };
    let set = loader.discover()?;
    // NI-7 (2026-10-05 批3c修订): per-document degradation diagnostics ride
    // the partial result — each skipped document is named, the layer keeps
    // the rest.
    for warning in set.warnings() {
        err_out(format!("shadow: warning: instruction skipped: {warning}"));
    }
    Ok(String::from_utf8_lossy(&set.prefix_inject()).into_owned())
}

/// [`discover_project_context`] bounded at the directory itself (contract
/// 232 批2修订, third-party review NI-1): the ADDITIONAL-layer composition
/// uses this so a sibling root never re-collects the ancestors the main
/// chain already carries (duplicate injection) and an un-rooted root never
/// walks up to the filesystem root (out-of-scope injection). The global
/// chain stays deliberately absent (same `None` = chain-only rule).
pub(crate) fn discover_additional_root_context(
    root: &std::path::Path,
    trusted: bool,
) -> Result<String, shadow_instructions::InstructionError> {
    let loader = shadow_instructions::InstructionLoader::without_global(root, trusted)
        .with_walk_ceiling(root);
    let set = loader.discover()?;
    // A5 (2026-10-06 收口评审): the additional root's per-document
    // degradation diagnostics surface too (root-prefixed), not silently
    // dropped like the main-chain face's siblings used to be.
    for warning in set.warnings() {
        err_out(format!(
            "shadow: warning: instruction skipped in additional root {}: {warning}",
            root.display()
        ));
    }
    Ok(String::from_utf8_lossy(&set.prefix_inject()).into_owned())
}

/// Assembles the session system prompt through the single composition
/// point (contract 158): the compiled-in baseline is ALWAYS present — a
/// trusted project's instruction lines ride the `<user-instructions>`
/// layer over it, never replacing it. Untrusted projects contribute no
/// instructions (the 042 trust gate stays upstream in
/// [`shadow_config::Config::project_instructions`]), and the composed
/// output is byte-identical to the no-instructions assembly. Shared by
/// `run` / interactive / rpc — the shared caller of the three entries.
///
/// The AGENTS.md chain (contract 159) rides the `<project-context>` layer:
/// discovered once here through [`discover_project_context`], the only
/// production discovery call. A discovery failure (unreadable file, broken
/// `@import`, oversized document) degrades to an empty layer with a named
/// warning on stderr — the session still runs on the full baseline instead
/// of losing it to one bad markdown file.
///
/// Resolves the session's memory store AND settings in ONE pass (contract
/// 160): the store lives INSIDE the project (user decision 2026-09-01,
/// `<project_root>/.shadow/memory/`), so it no longer depends on a
/// platform-global base. Returning both kills the second
/// `resolve_memory_settings` call the recaller construction used to make —
/// one resolution, one typed value threaded everywhere.
///
/// Trust gate (review 2026-09-01 on commit 082b5d2): the store now lives
/// INSIDE the project, so its `MEMORY.md` index is project content — an
/// untrusted project gets NO store (zero reads, zero index injection into
/// the prompt, zero extraction writes), the same zero-exposure discipline
/// the AGENTS.md chain (159), the project skills tier (171) and the
/// lazy-instruction tracker (172) already enforce. The gate sits here in
/// the ONE resolver all entry points share, so no entry can bypass it.
///
/// Returns `Err` for INVALID `[memory]` keys — a zero cadence is a classified
/// startup error, never a silent default (the spec pins this). `Ok((None,
/// _))` means memory is disabled, the project is untrusted, or the store
/// cannot open — the session then runs with no memory layer and no auto
/// extraction (a warning only when the store cannot open, never a startup
/// failure: memory is an enhancement, not a dependency).
pub(crate) fn open_memory_store(
    config: Option<&shadow_config::Config>,
) -> Result<
    (
        Option<shadow_memory::MemoryStore>,
        shadow_config::MemorySettings,
    ),
    String,
> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    open_memory_store_in(config, &cwd)
}

/// The pure core of [`open_memory_store`] with the project root injected —
/// the same split `global_skills_dir`/`global_skills_dir_from` uses, so
/// tests pin the trust gate without mutating the process CWD (a
/// process-global mutation races every concurrently running test).
fn open_memory_store_in(
    config: Option<&shadow_config::Config>,
    project_root: &std::path::Path,
) -> Result<
    (
        Option<shadow_memory::MemoryStore>,
        shadow_config::MemorySettings,
    ),
    String,
> {
    let settings = shadow_config::resolve_memory_settings(config)?;
    for line in shadow_config::memory_unknown_key_warnings(config) {
        err_out(format!("shadow: warning: {line}"));
    }
    if !settings.enabled {
        return Ok((None, settings));
    }
    let trusted = config.is_some_and(shadow_config::Config::project_trusted);
    if !trusted {
        return Ok((None, settings));
    }
    match shadow_memory::MemoryStore::open(project_root) {
        Ok(store) => Ok((Some(store), settings)),
        Err(error) => {
            err_out(format!(
                "shadow: warning: memory store unavailable ({error}); continuing without memory"
            ));
            Ok((None, settings))
        }
    }
}

/// The ONE memory-aware assembly (contract 160): resolves the store and the
/// typed settings, renders the index layer into the composed system prompt
/// through the shared `_with_globals` path (global-dir discovery stays in
/// this file — the single-discovery structural guard pins that), and hands
/// both back so the entry point builds its [`MemoryRecaller`] over the SAME
/// store instance with the SAME resolution.
///
/// # Errors
///
/// Returns the classified `[memory]` resolution error (invalid cadence keys
/// are startup errors, never silent defaults).
///
/// Contract 206/207: Minimal closes the whole memory pipeline BEFORE any
/// store exists — the store directory is never created, `[memory]` settings
/// are never resolved, the index is never read. The `(None, _)` disabled
/// semantics are what the entries already build their recaller over, so
/// extraction, dream and recall produce zero events and zero file writes.
pub(crate) fn apply_memory_instructions_for_profile(
    agent: &mut AgentLoop,
    config: Option<&shadow_config::Config>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<
    (
        Option<shadow_memory::MemoryStore>,
        Option<shadow_config::MemorySettings>,
        SessionPromptLayers,
    ),
    String,
> {
    if startup_profile.is_minimal() {
        let layers = apply_project_instructions_with_globals(
            agent,
            config,
            shadow_instructions::InstructionLoader::platform_global_dir(),
            "",
            crate::completion::global_skills_dir(),
            startup_profile,
        );
        return Ok((None, None, layers));
    }
    let (memory_store, settings) = open_memory_store(config)?;
    // The startup index repair, BEFORE the single injection read below
    // (operator report 2026-10-23): a store left mid-write by an abandoned
    // reflection pass has topic files on disk whose index lines were never
    // written, and the injected layer is the index — so an un-repaired
    // store silently hides those memories from the main agent for the whole
    // session. The repair is pure scan+parse (zero LLM calls) and skips the
    // write when the index already matches, so a healthy store pays one
    // directory scan. A failure is ONE stderr warning and never blocks
    // startup. It runs before `memory_layer_with_truncation` for the reason
    // that read is single-sourced: repairing afterwards would leave the
    // layer describing the pre-repair file.
    if let Some(store) = memory_store.as_ref() {
        match shadow_core::memory::repair_index_on_startup(store) {
            Ok(report) if !report.diagnostics.is_empty() => {
                // A repair that DROPPED a file from the index is the
                // operator's business (the file stays on disk): surface the
                // same one-line-per-refusal shape the dream/drain faces use.
                for diagnostic in &report.diagnostics {
                    err_out(format!(
                        "shadow: warning: memory index repair: {diagnostic}"
                    ));
                }
            }
            Ok(_) => {}
            Err(error) => {
                err_out(format!(
                    "shadow: warning: memory index repair failed ({error}); the injected index may be stale"
                ));
            }
        }
    }
    // ONE read for the layer AND its truncation warning (contract 180
    // second revision, single-read fix): the earlier shape rendered the
    // layer through `memory_layer_of` and then re-read the index for the
    // warning — an index rewrite between the two reads surfaced a warning
    // that did not describe what the model received (double-read TOCTOU,
    // review finding 6). The shared `MemoryLayerAssembly` carries both
    // faces of the same read.
    // Minimal never reaches here (the arm above already returned): the
    // memory resolver is a discovery face with zero calls under the
    // profile, so the truncation-warning read cannot exist on that path
    // (contract 206) — no dead re-check of the same predicate.
    let assembly = memory_store
        .as_ref()
        .map(shadow_core::memory::memory_layer_with_truncation);
    let layer = assembly
        .as_ref()
        .map_or_else(String::new, |assembly| assembly.layer.clone());
    let layers = apply_project_instructions_with_globals(
        agent,
        config,
        shadow_instructions::InstructionLoader::platform_global_dir(),
        &layer,
        crate::completion::global_skills_dir(),
        startup_profile,
    );
    // Contract 180: a read-time index truncation is operator-visible — the
    // same WARNING the model received rides the stderr diagnostic trail
    // (headless faces have no timeline; silencing it would hide the
    // dropped-index tail the model just saw).
    if let Some(assembly) = assembly
        && let Some(warning) = assembly.warning
    {
        err_out(format!("shadow: warning: {warning}"));
    }
    let settings = memory_store.is_some().then_some(settings);
    Ok((memory_store, settings, layers))
}

/// Renders the `<project-context>` layer for one assembly. Since NI-7
/// (2026-10-05 批3c修订) discovery degrades PER DOCUMENT — a bad markdown
/// file skips itself with a named warning while the layer keeps the rest —
/// so this face returns an empty layer only when NOTHING was loadable or
/// the aggregate budget rejected the chain; the stderr warning remains the
/// outermost fallback for those residual failures.
fn project_context_layer_or_warn(
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
    trusted: bool,
) -> String {
    match discover_project_context(cwd, global_dir, trusted) {
        Ok(text) => text,
        Err(error) => {
            err_out(format!(
                "shadow: warning: project instruction files not loaded ({error}); \
                 continuing without them"
            ));
            String::new()
        }
    }
}

/// The five text layers of the session prompt, captured at assembly time
/// (contract 186): the late-toolset rebuild composes over these frozen
/// strings plus the loop's live registry, so only the `{{TOOLS}}` listing
/// moves when the background MCP wiring lands — the 158 snapshot discipline
/// (a session-stable layer never re-reads disk mid-session) holds unchanged.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionPromptLayers {
    /// Trusted `[project] instructions` joined with newlines.
    pub user_instructions: String,
    /// The rendered AGENTS.md chain layer.
    pub project_context: String,
    /// The rendered memory index layer.
    pub memory: String,
    /// The rendered skills listing layer.
    pub skills: String,
    /// The rendered subagent catalogue layer.
    pub agents: String,
    /// The startup profile this freeze composed under (contract 206): the
    /// late-toolset rebuild recomposes with the SAME baseline source, so a
    /// background wiring landing can never resurrect the full baseline in
    /// a Minimal session.
    pub startup_profile: shadow_protocol::StartupProfile,
}

/// Rebuilds the session prompt for a LATE toolset change (contract 186):
/// the background MCP wiring landed tools after the session prompt froze,
/// so the `{{TOOLS}}` listing must recompose over the now-larger registry
/// through the contract-062 replace channel (`toolset_changed_rebuild`).
/// The non-tool layers ride the assembly-time snapshot; the tool listing,
/// working directory, frozen date and environment come off the loop — the
/// same single-source composition the first freeze used.
pub(crate) fn rebuild_prompt_for_late_toolset(
    agent: &AgentLoop,
    layers: &SessionPromptLayers,
) -> String {
    compose_session_prompt(
        agent,
        layers.startup_profile,
        &layers.user_instructions,
        &layers.project_context,
        &layers.memory,
        &layers.skills,
        &layers.agents,
    )
}

/// The cache-linkage warm-up after a rebuilt prefix (contract 228 face,
/// shared by `/reload` and `/cd` — 2026-10-02 contract 230 extraction):
/// the legal prefix request (live system prompt + FULL tool table + a
/// trailing user message — the shape real turns share and the 094
/// truncation accepts) under a 10s cap, the outcome surfaced as lines
/// instead of vanishing with a discarded `let _`. Returns
/// `(infos, warnings)` for the caller's timeline notices.
pub(crate) async fn warm_up_rebuilt_prefix(agent: &AgentLoop) -> (Vec<String>, Vec<String>) {
    let provider = agent.provider_handle();
    if !provider.warm_up_supported() {
        return (vec!["cache prefix rebuilt".to_owned()], Vec::new());
    }
    let request = agent.warm_up_request();
    let run = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        provider.warm_up(&request),
    )
    .await;
    match run {
        Ok(Ok(())) => (
            vec!["cache prefix rebuilt; warm-up completed".to_owned()],
            Vec::new(),
        ),
        Ok(Err(error)) => (
            Vec::new(),
            vec![format!("cache prefix rebuilt; warm-up failed: {error}")],
        ),
        Err(_) => (
            Vec::new(),
            vec!["cache prefix rebuilt; warm-up timed out".to_owned()],
        ),
    }
}

/// The host-produced `session_end` fire for one exit funnel (contract 229;
/// single source for the interactive exit funnel and the headless run's
/// clean exit — serve fires through its own runner after the agent handle
/// is gone). A failure is a warning line, never a blocked exit.
pub(crate) async fn fire_session_end_hook(agent: &AgentLoop) {
    if let Err(reason) = agent
        .fire_host_event(
            shadow_hooks::HookEvent::SessionEnd,
            agent.hook_identity_context(agent.tool_context().cwd().get()),
        )
        .await
    {
        err_out(format!("shadow: warning: session_end hook: {reason}"));
    }
}

/// Composes the session system prompt over an already-resolved layer triple
/// (the trusted `[project] instructions` text, the rendered AGENTS.md chain,
/// and the memory index layer — contract 160's compose parameter, the ONLY
/// channel memory content enters the system prompt through). Registry,
/// working directory and frozen date come off the loop — the same
/// single-source composition [`apply_project_instructions_with_globals`]
/// freezes with and the contract-062 rebuild path recomposes with, so a
/// rebuild can never drift from the startup shape.
fn compose_session_prompt(
    agent: &AgentLoop,
    startup_profile: shadow_protocol::StartupProfile,
    user_instructions: &str,
    project_context: &str,
    memory: &str,
    skills: &str,
    agents: &str,
) -> String {
    // A non-UTF-8 cwd degrades to a lossy rendering (same policy as the
    // grep tool's path handling), never to an empty tail line — the model
    // must always see the directory tools execute against. The environment
    // facts ride the session-frozen memo: a fingerprint rebuild re-composes
    // the prompt with the SAME snapshot the first assembly took, so no
    // on-disk change can flip a session-stable field mid-session.
    // Contract 206 (review fix PR-12): Minimal resolves BEFORE any
    // environment collection — its cheap cwd/date facts never pay the git
    // walk and `which` probes the Full snapshot spends (the environment
    // layer is None under Minimal regardless). Full collects the frozen
    // session snapshot exactly as before (the 062/159 rebuild path rides
    // the same memo).
    let minimal = startup_profile.is_minimal();
    // The Full arm BORROWS the snapshot's fields (review round fix): the
    // frozen context already returns an owned clone of the memo, so cloning
    // cwd and the environment block again copied every field twice per
    // composition.
    let full_snapshot;
    let minimal_cwd;
    let (cwd, date, environment) = if minimal {
        minimal_cwd = agent
            .tool_context()
            .cwd()
            .get()
            .to_string_lossy()
            .into_owned();
        (minimal_cwd.as_str(), agent.frozen_session_date(), None)
    } else {
        full_snapshot = agent.frozen_prompt_context();
        (
            full_snapshot.cwd.as_str(),
            full_snapshot.date,
            Some(&full_snapshot.environment),
        )
    };
    // REQ-SHADOW-056: Minimal resolves to its own reduced asset before the
    // custom-baseline slot is consulted (the flag combination is rejected at
    // dispatch, so a Minimal session never carries one). A Full session with
    // a frozen operator baseline composes over IT; otherwise the bundled
    // asset applies and the bytes are unchanged.
    //
    // The baseline rides the tool context's shared slot rather than a
    // parameter: every rebuild path (`/cd`, `/add-dir`, the late-toolset
    // recomposition after background MCP wiring, `/reload`) reaches this one
    // function, and a parameter would have to be threaded through all of
    // them — the exact drift the single-composition rule exists to prevent.
    let custom_baseline = if minimal {
        None
    } else {
        agent.tool_context().custom_baseline()
    };
    let baseline = if minimal {
        shadow_core::prompt::BaselineSource::BundledMinimal
    } else {
        custom_baseline.map_or(shadow_core::prompt::BaselineSource::Bundled, |text| {
            shadow_core::prompt::BaselineSource::Custom(text)
        })
    };
    let tools = shadow_core::prompt::registry_tool_pairs(agent.registry());
    let tool_refs: Vec<(&str, &str)> = tools
        .iter()
        .map(|(name, usage)| (name.as_str(), usage.as_str()))
        .collect();
    // Contract 232: the additional directories' instruction layer rides
    // AFTER the assembly-time chain — the additive tail the `/add-dir`
    // apply face extends, never a rewrite of the frozen text. The
    // empty-slot gate keeps a feature-less session byte-identical.
    let additional = agent.tool_context().additional_context().get();
    let combined;
    let project_context = if additional.is_empty() {
        project_context
    } else if project_context.is_empty() {
        // An empty frozen chain takes the additive tail verbatim (2026-10-03
        // review F-22): no orphan blank line ahead of the layer.
        additional.as_str()
    } else {
        combined = format!("{project_context}\n\n{additional}");
        combined.as_str()
    };
    let layers = shadow_core::prompt::PromptLayers {
        user_instructions,
        project_context,
        memory,
        skills,
        agents,
        cwd,
        date,
        environment,
    };
    shadow_core::prompt::compose_system_prompt_with_capabilities(
        baseline,
        &layers,
        &tool_refs,
        shadow_core::prompt::CapabilityFacts::from_registry(agent.registry()),
    )
    .expect(
        "the session baseline cannot assemble: the bundled asset's capability markers are \
         malformed (duplicated, or the bullet marker sits inside other content) — the error text \
         names the offending marker; an empty tool listing cannot reach this point",
    )
}

/// The assembly with the global instruction directory injected: production
/// passes the platform default (`InstructionLoader::platform_global_dir`,
/// `None` when no home directory exists), tests pass an isolated temporary
/// directory so fixtures never read the operator's real global file. The
/// memory layer text is the caller-resolved render (contract 160: the entry
/// points resolve the store once and reuse it for the recaller); an empty
/// string omits the section entirely. The `skills_global_dir` feeds the
/// skills listing discovery (contract 171); `None` skips global-skill
/// collection entirely, keeping hermetic fixtures free of the operator's
/// real global skills.
pub(crate) fn apply_project_instructions_with_globals(
    agent: &mut AgentLoop,
    config: Option<&shadow_config::Config>,
    global_dir: Option<std::path::PathBuf>,
    memory_layer: &str,
    skills_global_dir: Option<std::path::PathBuf>,
    startup_profile: shadow_protocol::StartupProfile,
) -> SessionPromptLayers {
    // Contract 206 Minimal branch — the standalone baseline-minimal asset
    // over CWD/Date only. Every discovery face is skipped BEFORE
    // construction: no instruction loader, no project-context walk, no
    // skills or agents listing, no config instruction layers, and no lazy
    // channel (trusted projects included). The frozen layers carry the
    // profile so the late-toolset rebuild recomposes with the same
    // baseline source.
    if startup_profile.is_minimal() {
        let prompt = compose_session_prompt(agent, startup_profile, "", "", "", "", "");
        agent.set_system_prompt(prompt);
        return SessionPromptLayers {
            startup_profile,
            ..SessionPromptLayers::default()
        };
    }
    let instructions = config.map_or_else(Vec::new, shadow_config::Config::project_instructions);
    let joined = instructions.join("\n");
    let trusted = config.is_some_and(shadow_config::Config::project_trusted);
    // Lazy module-level instruction channel (contract 172): armed ONLY for
    // trusted projects — an untrusted project never gets a tracker, so no
    // instruction file below the cwd is ever read or injected through the
    // lazy channel (zero reads, zero injections, the absolute rule; the
    // same trust gate the eager chain rides).
    if trusted {
        agent.enable_lazy_instructions(Arc::new(std::sync::Mutex::new(
            shadow_instructions::LazyTracker::trusted(),
        )));
    }
    let project_context =
        project_context_layer_or_warn(&agent.tool_context().cwd().get(), global_dir, trusted);
    // 用户定夺·CC 对齐 (contract 023/159, 2026-09-27): freeze the SAME
    // composed string into the tool context's shared slot so every
    // subagent child prefix renders the project instructions the parent
    // prompt carries — one discovery, one freeze, both faces byte-identical
    // (first set wins; a late recompose keeps the original snapshot).
    let _frozen_first = agent
        .tool_context()
        .set_project_context(project_context.clone());
    let (skills, skill_warnings, discovered) = skills_layer_with_diagnostics(
        &agent.tool_context().cwd().get(),
        skills_global_dir,
        trusted,
    );
    for warning in &skill_warnings {
        err_out(warning);
    }
    // Contract 234: the SAME single discovery snapshot bridges into the
    // skill activation RECORD — listing and record can never disagree about
    // what exists (the trust semantics ride the loader: an untrusted
    // project tree contributes no entries, so its SKILL.md paths produce no
    // activation record). Observation only: nothing is enforced from it.
    // Attached once per session; a late prompt recompose (background MCP
    // landing) keeps the assembly-time snapshot.
    let activation_entries: Vec<shadow_core::toolkit::SkillActivationEntry> = discovered
        .iter()
        .map(|skill| shadow_core::toolkit::SkillActivationEntry {
            name: skill.name.clone(),
            source_path: skill.source_path.clone(),
            allowed_tools: skill.allowed_tools.clone(),
            model_activatable: skill.model_invocable(),
            user_activatable: skill.user_invocable,
        })
        .collect();
    // Attached through the named face (review fix V-7): the raw
    // `skill_activations.set` became `attach_skill_activations` — idempotent
    // by contract (a re-run assembly keeps the FIRST snapshot: the 171
    // freeze), with the freeze semantics documented at the method instead of
    // buried in a `let _unused`.
    agent
        .tool_context()
        .attach_skill_activations(Arc::new(std::sync::Mutex::new(
            shadow_core::toolkit::SkillActivationState::new(activation_entries),
        )));
    let agents = agents_listing_layer(agent);
    let prompt = compose_session_prompt(
        agent,
        startup_profile,
        &joined,
        &project_context,
        memory_layer,
        &skills,
        &agents,
    );
    agent.set_system_prompt(prompt);
    // Contract 186 snapshot: the exact layer strings this freeze composed
    // — the late-toolset rebuild (background MCP landing) recomposes over
    // these same strings, so only the tool listing moves.
    SessionPromptLayers {
        user_instructions: joined,
        project_context,
        memory: memory_layer.to_owned(),
        skills,
        agents,
        startup_profile,
    }
}

/// Renders the agents listing layer (contract 164 review fix F1): the
/// spawnable subagent catalogue read off the loop's OWN runtime — the
/// built-in default first (the runtime's spec table head), then every
/// bridged custom agent with its carried description. One source of truth:
/// whatever `wire_runtime_capabilities_tuned` installed is exactly what
/// the model is shown, so a listing entry can never reference a spec the
/// task tool would reject (review fix 188-F12: the former pointer named
/// the embedder shim, which ignores shadow.toml and is not the production
/// assembly point).
pub(crate) fn agents_listing_layer(agent: &AgentLoop) -> String {
    let pairs = agent
        .tool_context()
        .subagent()
        .map_or_else(Vec::new, |runner| runner.spec_pairs());
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(name, description)| (name.as_str(), description.as_str()))
        .collect();
    shadow_core::prompt::agents_listing_layer(&refs)
}

/// Renders the skills listing layer for one assembly (contract 171): the
/// global directory plus the project tree under 159's exact trust-family
/// semantics — the global tier is the operator's own domain and loads
/// regardless of project trust; the project tree loads only for trusted
/// projects (`SkillLoader::discover` enforces both, the same shape
/// `InstructionLoader::discover` gives instructions). `None` as the global
/// dir means "no global directory configured": the global tier is skipped
/// entirely (never a CWD-relative stand-in — a relative path would let a
/// repo-supplied directory impersonate the operator's globals, which load
/// outside the trust gate) while the project tier still contributes
/// (`without_global` parity — None never silently costs the trusted project
/// its own skills). Only model-invocable skills enter the
/// listing; parse errors AND the untrusted skip hint are returned as
/// diagnostics (the caller warns on stderr), never fatal — one corrupt
/// SKILL.md must not cost the session its whole skills layer, and a
/// trust-gated skip must not masquerade as "no skills exist" (contract 086
/// observability family). Read ONCE here (snapshot discipline 158/171):
/// mid-session disk changes reach the prompt next session.
pub(crate) fn skills_layer_with_diagnostics(
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
    trusted: bool,
) -> (String, Vec<String>, Vec<shadow_skills::Skill>) {
    let rescan = skills_rescan(cwd, global_dir, trusted);
    let mut diagnostics: Vec<String> = rescan
        .errors
        .iter()
        .map(|error| format!("shadow: warning: skill skipped: {error}"))
        .collect();
    // The hint body is single-sourced on the loader; only the stderr prefix
    // is a run-mode concern (interactive assembles its timeline-notice form
    // from the same body).
    if let Some(hint) = rescan.untrusted_hint {
        diagnostics.push(format!("shadow: warning: {hint}"));
    }
    (
        skills_listing_layer(&rescan.skills),
        diagnostics,
        rescan.skills,
    )
}

/// The typed skills rescan (contract 228, 2026-10-02 review fix): the
/// discovery facts with the class-rejection signal TYPED — parse /
/// unreadable failures in `errors`, the trust-gated skip hint separate —
/// so the reload face never re-derives control flow from display-text
/// matching.
pub(crate) struct SkillsRescan {
    /// The discovered skills (the reload diff baseline candidates).
    pub skills: Vec<shadow_skills::Skill>,
    /// Parse / unreadable failures: a non-empty vec REJECTS the reload
    /// class (the previous definitions stay effective).
    pub errors: Vec<String>,
    /// The untrusted-project skip hint (observability, never a rejection —
    /// a trust-gated skip must not masquerade as a failure, contract 086).
    pub untrusted_hint: Option<String>,
}

/// The single discovery walk behind [`skills_layer_with_diagnostics`]:
/// discovery only, no listing-text build — the rpc reload baseline
/// fingerprints the discovery without rebuilding prompt text it never
/// renders (the walk itself is shared with the assembly face's own walk by
/// design: the assembly face does not expose its typed result).
pub(crate) fn skills_rescan(
    cwd: &std::path::Path,
    global_dir: Option<std::path::PathBuf>,
    trusted: bool,
) -> SkillsRescan {
    let loader = shadow_skills::SkillLoader::new(cwd, global_dir, trusted);
    let (skills, errors) = loader.discover();
    let untrusted_hint = loader.untrusted_skip_diagnostic();
    SkillsRescan {
        skills,
        errors,
        untrusted_hint,
    }
}

/// The root-set variant (contract 232): one scan per root (the session cwd
/// first), name-level dedup with FIRST SEEN winning — a cwd-tree skill
/// outranks a same-named additional-root skill by construction. The GLOBAL
/// skills directory rides the FIRST root only (2026-10-03 review F-7): the
/// global tier is identical for every root, so re-scanning it per root
/// multiplied both the I/O and the per-bad-skill warning lines by the root
/// count. Errors accumulate across roots; the trust hint rides the FIRST
/// root only (one operator line, not one per root).
pub(crate) fn skills_rescan_roots(
    roots: &[std::path::PathBuf],
    global_dir: Option<&std::path::PathBuf>,
    trusted: bool,
) -> SkillsRescan {
    let mut merged = Vec::new();
    let mut errors = Vec::new();
    let mut untrusted_hint = None;
    for (index, root) in roots.iter().enumerate() {
        let global = if index == 0 {
            global_dir.cloned()
        } else {
            None
        };
        let rescan = skills_rescan(root, global, trusted);
        merged.extend(rescan.skills);
        errors.extend(rescan.errors);
        if index == 0 {
            untrusted_hint = rescan.untrusted_hint;
        }
    }
    let mut seen = std::collections::HashSet::new();
    merged.retain(|skill| seen.insert(skill.name.clone()));
    SkillsRescan {
        skills: merged,
        errors,
        untrusted_hint,
    }
}

/// The model-facing skills listing layer (only model-invocable skills
/// enter the listing), extracted so the reload face rebuilds it exactly
/// when the class applied — never eagerly per rescan.
pub(crate) fn skills_listing_layer(skills: &[shadow_skills::Skill]) -> String {
    let entries: Vec<shadow_core::prompt::SkillListingEntry<'_>> = skills
        .iter()
        .filter(|skill| skill.model_invocable())
        .map(|skill| shadow_core::prompt::SkillListingEntry {
            name: skill.name.as_str(),
            description: skill.description.as_str(),
            when_to_use: skill.when_to_use.as_deref(),
            version: skill.version.as_deref(),
            source_path: &skill.source_path,
        })
        .collect();
    shadow_core::prompt::skill_listing_layer(&entries)
}

/// Persists the terminal events of a failed turn, so the prompt already
/// written for it has a matching terminal event and a resume does not replay a
/// dangling unanswered prompt (contract 048).
fn persist_terminal_events(
    store: &shadow_rollout::SessionStore,
    session_id: Option<&str>,
    agent: &AgentLoop,
) {
    if let Some(sid) = session_id
        && let Err(e) = store.append_batch(sid, agent.last_events())
    {
        err_out(format!(
            "shadow: warning: failed to persist terminal events: {e}"
        ));
    }
}

/// The stranded-delegation diagnostic for the fail path (2026-10-20, review
/// finding 16): `fail_turn` exits before the completion drain, so a finished
/// but undelivered child — or one still running when the turn died — would
/// vanish silently. Pure (returns the line, the caller owns the stderr
/// write) so the wording is unit-testable; `None` when nothing is stranded.
fn stranded_delegation_warning(queued: usize, pending: usize) -> Option<String> {
    if queued == 0 && pending == 0 {
        return None;
    }
    Some(format!(
        "shadow: warning: the failed turn strands {queued} undelivered background delegation \
         result(s) and {pending} still-running child(ren); finished children's records ride \
         the session events"
    ))
}

/// Persists a failed turn's terminal events and emits the run failure
/// report (one shape for the json and plain modes), so `run` stays under the
/// line budget and the failure path has a single home. The LSP ordered reap
/// rides this funnel (review round D2): the failed turn is exactly where
/// lazily spawned servers are most likely to leak.
async fn fail_turn(
    json: bool,
    store: &shadow_rollout::SessionStore,
    session_id: Option<&str>,
    agent: &AgentLoop,
    error: &shadow_core::agent::LoopError,
    lsp_manager: Option<&std::sync::Arc<shadow_lsp::LspRouter>>,
) -> ExitCode {
    persist_terminal_events(store, session_id, agent);
    reap_lsp(lsp_manager).await;
    if json {
        let report = serde_json::json!({
            "ok": false,
            "session_id": session_id,
            "error": error.to_string(),
        });
        out(serde_json::to_string(&report).expect("report serializes"));
        return ExitCode::from(1);
    }
    err_out(format!("shadow: {error}"));
    ExitCode::from(1)
}

/// The per-change step of the config watcher (contract 191): diffs the
/// reloaded document against the last read and forwards the redacted
/// summary as a `config_reload` trace. Factored out of the thread body so
/// the diff→DebugTrace chain is testable without filesystem timing.
pub(crate) fn forward_config_reload_trace(
    sink: &shadow_debug::SinkHandle,
    last: Option<&str>,
    current: &str,
) {
    // The diff is the expensive half (a full document parse), so it runs only
    // on an armed sink AND only when the change actually altered a key.
    if !sink.is_armed() {
        return;
    }
    let Some(summary) = shadow_config::reload::settings_diff_summary(last.unwrap_or(""), current)
    else {
        return;
    };
    sink.emit(shadow_debug::DebugEvent::new(
        shadow_debug::DebugChannel::Loop,
        summary,
    ));
}

/// The config watcher's re-arm cadence (contract 191 review fix): a plain
/// `wait_change` timeout re-arms the wait — the step only paces the re-arm,
/// no semantics ride on its length (a shorter step wakes more often, a
/// longer one sleeps longer; nothing else changes).
const CONFIG_WATCH_WAIT_STEP: std::time::Duration = std::time::Duration::from_secs(30);

/// Spawns the config hot-reload watcher thread (contract 191, user decision
/// option A): watches the project `shadow.toml` (019 `DebouncedWatcher`),
/// diffs each change against the last read through the shadow-config single
/// source, and forwards the redacted summary as a `config_reload` debug
/// trace. Fire-and-forget: the thread dies with the process.
pub(crate) fn spawn_config_reload_debug_watcher(
    cwd: std::path::PathBuf,
    sink: shadow_debug::SinkHandle,
) {
    spawn_config_reload_debug_watcher_for_profile(cwd, sink, shadow_protocol::StartupProfile::Full);
}

/// [`spawn_config_reload_debug_watcher`] under an explicit startup profile
/// (contract 207): a Minimal session starts ZERO background prefetch tasks
/// — under Minimal the call returns before the thread spawn, so no watcher
/// exists even when `--debug` armed the debug slot. The entry point without
/// a profile face (rpc) keeps the Full-delegating wrapper unchanged.
pub(crate) fn spawn_config_reload_debug_watcher_for_profile(
    cwd: std::path::PathBuf,
    sink: shadow_debug::SinkHandle,
    startup_profile: shadow_protocol::StartupProfile,
) {
    if startup_profile.is_minimal() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("shadow-watch-cfg".to_owned())
        .spawn(move || {
            // This watcher exists for the config file alone, so it arms exactly
            // that file's directory, NON-recursively. Arming the whole project
            // root (the pre-2026-10-23 shape) put every `target/` directory under
            // a kernel watch for a face that only ever reads `shadow.toml`.
            let roots = vec![(cwd.clone(), false)];
            let Ok(watcher) = shadow_config::reload::DebouncedWatcher::watch(
                &roots,
                std::time::Duration::from_millis(300),
            ) else {
                return;
            };
            let config_path = cwd.join("shadow.toml");
            let mut last = std::fs::read_to_string(&config_path).ok();
            // Long-lived wait (review fix): `wait_change` keeps quiet and death
            // apart — a plain timeout re-arms the wait, only a gone watcher
            // ends the thread. The first cut read `next_change(..).is_some()`,
            // which collapses the two into one `None` and killed the loop
            // after the first silent second, taking the config-reload face
            // with it.
            loop {
                let changed = match watcher.wait_change(CONFIG_WATCH_WAIT_STEP) {
                    Ok(path) => path,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                };
                // Only the project file's own changes re-read (review fix):
                // the watch root is the whole cwd, so without the filter every
                // target/ or .git/ churn would pay a read+parse+diff for a
                // no-op summary.
                if changed != config_path {
                    continue;
                }
                let current = std::fs::read_to_string(&config_path).unwrap_or_default();
                forward_config_reload_trace(&sink, last.as_deref(), &current);
                last = Some(current);
            }
        })
        .ok();
}

#[allow(
    clippy::too_many_lines,
    reason = "one-shot assembly: provider, session limits, persistence and the report loop read as one linear script; splitting it would hide the ordering constraints (shadow-147 limits land before prompt seeding)"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "the entry threads the dispatch inputs one-to-one (the GlobalSwitches precedent: a params struct would hide which caller passes which)"
)]
pub async fn run(
    prompt: String,
    json: bool,
    fixture: Option<String>,
    selection: crate::ResumeSelection,
    no_approve: bool,
    debug: bool,
    startup_profile: shadow_protocol::StartupProfile,
    add_dirs: Vec<String>,
    system_prompt: Option<String>,
    system_prompt_file: Option<std::path::PathBuf>,
) -> ExitCode {
    // Contract 184 F5 (revision): the single precheck runs FIRST — config
    // load errors (broken TOML included) and hook-section errors both
    // surface before any provider construction, through the same function
    // every entry mode uses. The Err is bare at the source (77ec1b2 review
    // F-1/F-2: the prefix lived at the source and every wrapping face
    // doubled it) — `fail` adds the one prefix the reporter owns.
    let config = match precheck_hooks() {
        Ok(config) => Some(config),
        Err(e) => return fail(json, &e, 2),
    };
    // REQ-SHADOW-047-CLI: diagnostics settings ride the SAME prechecked
    // config — a bad [diagnostics] key fails loudly before any assembly.
    let diag_inputs = match crate::diag::DiagInputs::resolve(config.as_ref()) {
        Ok(settings) => settings,
        Err(e) => return fail(json, &e, 2),
    };
    // REQ-SHADOW-056: the baseline resolves before any assembly face, so a
    // usage error (two CLI sources, an unreadable file, a `[prompt]` escape)
    // fails the run as the classified startup error it is rather than after
    // a session file was created.
    let custom_baseline = match resolve_custom_baseline(
        system_prompt.as_deref(),
        system_prompt_file.as_deref(),
        config.as_ref(),
    ) {
        Ok(resolved) => resolved,
        Err(e) => return fail(json, &e, 2),
    };
    // The resume TARGET resolves at the top (the 184 F5 fail-fast
    // discipline): `--continue` resolves its latest session before any
    // provider or assembly work, with the same message and exit code the
    // post-assembly block used to surface. Resolution must precede the
    // assembly faces — the profile fold below feeds contract 206's gates.
    // REQ-SHADOW-DEBUG: the store takes the session's sink (one store row per
    // append batch).
    let store = session_store_with_debug(diag_inputs.sink(debug));
    let resume = match &selection {
        crate::ResumeSelection::Continue => {
            // The degraded-row skip rides the SAME single-source face the
            // interactive picker resolves through (contract 194 review fix
            // — a degraded newest session must not own `--continue` here
            // any more than it does in the TUI).
            let summaries = store.session_summaries();
            let Some(latest) = crate::interactive::continue_target(&summaries) else {
                // A selection-class failure reports the same way as every
                // pre-turn failure (contract 052/009): `--json` emits the
                // `{"ok":false,...}` report on stdout, never a bare exit.
                return fail(json, crate::interactive::CONTINUE_NO_SESSION, 2);
            };
            Some(latest)
        }
        // The startup `--resume <value>` rides the SAME `/resume` lexer as
        // the TUI (contract 192): exact, ambiguous, refused and no-hit are
        // all classified HERE — the raw value never reaches `store.resume`
        // unfiltered, and every verdict wears the lexer's own wording (one
        // no-match sentence across both faces, 77ec1b2 review F-5).
        crate::ResumeSelection::Id(raw) => {
            match crate::interactive::resolve_resume_arg(&store, raw) {
                crate::interactive::ResumeMatch::Exact(id) => Some(id),
                crate::interactive::ResumeMatch::Ambiguous { title, hits } => {
                    return fail(
                        json,
                        &format!(
                            "--resume `{title}` matches multiple sessions: {}",
                            hits.join(", ")
                        ),
                        2,
                    );
                }
                crate::interactive::ResumeMatch::Refused { reason } => {
                    // A present-but-unreadable exact reference carries the
                    // store's own classified message (VersionTooNew /
                    // Corrupt) — never the false "no session matches"
                    // (77ec1b2 review F-3).
                    return fail(json, &reason, 2);
                }
                crate::interactive::ResumeMatch::NotFound => {
                    return fail(json, &crate::interactive::resume_no_match_message(raw), 2);
                }
            }
        }
        // Fresh and Picker carry no session id — the fresh-session faces.
        crate::ResumeSelection::Fresh | crate::ResumeSelection::Picker => None,
    };
    // Contract 205/206: on resume the SESSION HEADER's profile is the
    // resume-time single source — the launch flag loses (the
    // `LoadedSession` doc and interactive's fold already state it; every
    // assembly gate below now consumes it). A failed header read defers to
    // the launch profile on purpose: the same broken id resurfaces
    // verbatim from `resolve_session`'s seed, so the fold invents no
    // second failure face. A fresh session records the LAUNCH profile —
    // the create arm still runs only after the assembly validations, so a
    // classified startup failure leaves no session file behind (205
    // review F3's ordering is untouched).
    let effective_profile = effective_startup_profile(&store, resume.as_deref(), startup_profile);
    // The one sink this session emits through (REQ-SHADOW-DEBUG): the
    // provider gets it at construction, the loop receives it right after
    // construction, and the config watcher shares it. `silent`/`off` and an
    // unwritable root both yield the inert sink, so nothing downstream grows
    // an `Option` branch.
    let debug_sink = diag_inputs.sink(debug);
    let provider = match build_provider_for_profile(
        fixture.as_deref(),
        config.as_ref(),
        (debug || diag_inputs.settings.level.emits_traces())
            .then(|| std::sync::Arc::clone(&debug_sink)),
        effective_profile,
    ) {
        Ok(provider) => provider,
        Err(e) => {
            return fail(json, &e, 2);
        }
    };
    // Contract 206: the Minimal profile narrows at THIS registry-assembly
    // face — exactly the six core tools, each presenting its single-line
    // search hint, under the EFFECTIVE profile (the header wins on
    // resume). Extension wiring (MCP / LSP / Lua) is contract 207's gate;
    // the execution layer never sees a profile.
    let registry = if effective_profile.is_minimal() {
        shadow_core::builtin::minimal_core_registry()
    } else {
        builtin_registry()
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    // Contract 042 批2修订: the project rules layer respects the trust gate —
    // untrusted `allow` entries strip (tightening-only), reported via the
    // agent-warnings face.
    let rules_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let (rules, stripped_allows) =
        match crate::load_rules_gated(&cwd, config.as_ref(), rules_trusted) {
            Ok((rules, stripped)) => (rules, stripped),
            Err(e) => {
                return fail(json, &e, 2);
            }
        };
    for (file, entry) in &stripped_allows {
        report_agent_spec_warnings(&[format!(
            "rules file {file}: allow rule `{entry}` ignored (project is untrusted; only tightening rules load)"
        )]);
    }
    let trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    // Contract 164: custom agent definitions bridge into `task` spawn specs
    // before the runtime is wired (assembly-time discovery, no re-scan).
    // The trust flag reads the SAME gate the instructions chain rides
    // (164 review fix F2 — a tripped gate contributes no project tier).
    let (custom_specs, agent_warnings) =
        discover_agent_specs_for_profile(&cwd, global_agents_dir(), trusted, effective_profile);
    report_agent_spec_warnings(&agent_warnings);
    // One slot for the session: created here and threaded to the sandbox
    // gate AND the tool context (2026-10-03 review F-8 — the compiler
    // forces the sharing at every assembly).
    let additional_dirs = shadow_core::toolkit::AdditionalDirsSlot::default();
    let sandbox = match sandbox_or_exit(
        config.as_ref(),
        additional_dirs.clone(),
        json,
        diag_inputs.sink(debug),
    )
    .await
    {
        Ok(sandbox) => sandbox,
        Err(code) => return code,
    };
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    // REQ-SHADOW-052: declare this one-shot process in the project lock. The
    // guard lives to the end of `run`; the notice goes to stderr so `--json`
    // stdout stays pure protocol. Advisory — a conflict never refuses a turn.
    let _project_lock = crate::project_lock::acquire_for_headless(&cwd, "run", config.as_ref());
    // Contract-156 resolution rides at the entry point: a config error
    // (both-configured without a selector, misdeclared api_key_env, bad
    // base_url) fails the run here — never a silent no-web session.
    let web_search = match resolve_web_search(config.as_ref()) {
        Ok(target) => target,
        Err(e) => return fail(json, &e, 2),
    };
    // The config-shaped startup gates (contract 139/193 discipline): limits
    // and `[features]` resolved at the entry through the ONE shared gate —
    // a mistyped value is a classified startup failure, `--json` reports
    // `{"ok":false,...}`, and the assembly factory's re-arm panic stays
    // unreachable-by-construction.
    if let Err(e) = resolve_startup_config_gates(config.as_ref()) {
        return fail(json, &e, 2);
    }
    let accepts_images = match resolve_accepts_images(provider.capability(), config.as_ref()) {
        Ok(accepts) => accepts,
        // One parse, one error: the resolver already classifies the
        // override failure, so no second `accept_images_override` pass to
        // fish the message back out (shadow-cli review CLI-16).
        Err(e) => return fail(json, &e, 2),
    };
    let context = gated_context(
        cwd.clone(),
        no_approve,
        mode,
        rules,
        sandbox,
        additional_dirs,
        config.as_ref(),
        web_search,
        accepts_images,
    )
    // REQ-SHADOW-DEBUG: the tool layer shares the session's sink, so
    // lua / lsp / mcp / sandbox emit without touching this assembly.
    .with_debug_sink(std::sync::Arc::clone(&debug_sink));
    // Contract 156/161/203/204/207 and contract 164: the extension stage
    // (web tools → awaited MCP aggregate → LSP → Lua) lives in ONE shared home
    // now. This face awaits MCP before LSP — its own wire order, kept explicit
    // through `wire_headless` rather than folded into the interactive one — and
    // it owns no command dispatcher, so script-registered commands warn once
    // per script.
    let crate::assembly::extensions::WiredExtensions {
        registry,
        context,
        lsp_manager,
        mcp_wiring_warnings,
        flags: _flags,
        lua_load,
        ..
    } = match crate::assembly::extensions::wire_headless(
        registry,
        context,
        &crate::assembly::extensions::ExtensionFaces {
            config: config.as_ref(),
            profile: effective_profile,
            cwd: &cwd,
            consumes_lua_commands: false,
        },
    )
    .await
    {
        Ok(wired) => wired,
        Err(e) => return fail(json, &e, 2),
    };
    // Limits resolve BEFORE wiring: the boundary set travels into the
    // subagent runtime at construction, so children inherit what the parent
    // runs with (shadow-148).
    let limits = match shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    ) {
        Ok(limits) => limits,
        Err(e) => return fail(json, &e, 2),
    };
    // Contract 188: the subagent gate/depth resolve with the same
    // fail-startup discipline as every other limit — a mistyped key never
    // silently falls back.
    let agents = match shadow_config::resolve_agent_settings(config.as_ref()) {
        Ok(agents) => agents,
        Err(e) => return fail(json, &e, 2),
    };
    // Agents audit AG-3: the FINAL registry is known here — the interactive
    // entry defers this check to its MCP landing arm (see
    // report_agent_tool_warnings).
    report_agent_tool_warnings(&custom_specs, &registry);
    // Contract 200: the resolved `[compaction]` collapse settings ride the
    // SAME assembly pass (invalid keys fail the session build loudly) — the
    // params bundle carries them into the loop atomically with the face.
    let collapse = match shadow_config::collapse_settings_from_config(config.as_ref()) {
        Ok(settings) => settings,
        Err(e) => return fail(json, &e, 2),
    };
    let (mut agent, wired_context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
        shadow_core::subagent::TunedAssemblyParams {
            provider: Arc::clone(&provider),
            registry,
            context: &Arc::new(context),
            boundary: child_boundary_from(&limits),
            custom_specs,
            agents,
            collapse,
        },
    );
    agent = agent.with_debug_sink(std::sync::Arc::clone(&debug_sink));
    agent = match apply_session_limits(agent, &limits) {
        Ok(agent) => agent,
        Err(e) => return fail(json, &e.to_string(), 2),
    };
    // Contract 163: resolve the hook section and enable the channel on the
    // shared assembly (a misconfigured hook fails the startup here, the
    // same contract-048 discipline the provider credentials apply). The
    // wired context feeds the agent-hook bridge (163 review fix F2).
    if let Err(e) = apply_startup_effort(&agent, config.as_ref()) {
        return fail(json, &e, 2);
    }
    // REQ-SHADOW-043-CLI: the Lua hooks resolved from the same load ride
    // the registry (headless faces consume the hook channel).
    let (lua_hook_specs, lua_hook_warnings) = lua_hook_specs(&lua_load);
    for warning in &lua_hook_warnings {
        crate::err_out(format!("shadow: warning: lua hook: {warning}"));
    }
    if let Err(e) = apply_hooks_for_profile(
        &mut agent,
        &wired_context,
        config.as_ref(),
        effective_profile,
        false,
        &lua_hook_specs,
    ) {
        return fail(json, &e, 2);
    }
    // REQ-SHADOW-056: freeze the operator baseline into the session's
    // shared slot BEFORE the first composition — the same slot every rebuild
    // path and every task child reads, so the whole session runs one
    // identity. The repairs the normalizer made are announced here, where the
    // run face's stderr reporter lives.
    if let Some(text) = &custom_baseline.text {
        let _frozen_first = agent.tool_context().set_custom_baseline(text.clone());
    }
    for warning in &custom_baseline.warnings {
        crate::err_out(format!("shadow: warning: baseline: {warning}"));
    }
    // Contract 160: resolve the memory store once (invalid `[memory]` keys
    // fail the run here — a zero cadence is a classified startup error, never
    // a silent default), render the index layer over it, and let the same
    // store feed the turn-end recaller below.
    let (memory_store, memory_settings, prompt_layers) =
        match apply_memory_instructions_for_profile(&mut agent, config.as_ref(), effective_profile)
        {
            Ok(triple) => triple,
            Err(e) => return fail(json, &e, 2),
        };
    // The recaller forks the assembled session (provider, registry, prompt
    // prefix); `None` when memory is disabled — no store, no observer. The
    // settings ride the SAME resolution the assembly made (one pass, no
    // re-resolve).
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        let boundary = child_boundary_from(&limits);
        std::sync::Arc::new(shadow_core::memory::MemoryRecaller::new(
            store,
            settings,
            Arc::clone(&provider),
            &agent,
            Arc::clone(agent.registry()),
            boundary,
            // The frozen `<project-context>` layer doubles as the extraction
            // prompt's do-not-re-extract checklist (2026-10-14).
            prompt_layers.project_context.clone(),
        ))
    });
    // Contract 160 (2026-11-03 revision): the port rides the loop's tool
    // context — that is what makes the turn loop take a settled selection at
    // its next request head. Without the attach the selector still runs (and
    // bills), then the close-out drops its payload: recall silently dead on
    // this entry point.
    if let Some(recaller) = recaller.as_ref() {
        let installed = agent.set_recall_source(std::sync::Arc::clone(recaller) as _);
        debug_assert!(installed, "run attaches the recall port exactly once");
    }
    // The session identity resolves AFTER the assembly: a classified
    // startup failure ([memory] / [compaction]) must not leave a session
    // file behind (205 review F3), and the resume seed re-enters injected
    // paths into the lazy-instruction dedup set, which only exists once
    // the assembly above armed it (205 review F1).
    // Contract 192: only a session CREATED by this run earns an auto title
    // (a resumed or continued session keeps its own naming history).
    let fresh_session = !selection.resumes_existing();
    let mut persisted = true;
    let resolved = resolve_session(
        &store,
        &mut agent,
        provider.model(),
        effective_profile,
        resume.as_ref(),
        &mut persisted,
        json,
        trusted,
    );
    let (session_id, session_events) = match resolved {
        Some((id, events)) => (Some(id), Some(events)),
        None => (None, None),
    };
    // Contract 232: the seed face — the `--add-dir` flag values and the
    // `[workspace] additional_directories` key, one dedup'd set. The
    // resume arm above already restored a session's own set into the slot;
    // the seed unions on top. When the final set is non-empty the frozen
    // prompt re-composes so the additional instruction layer rides it from
    // turn one (an empty set leaves the freeze byte-identical). Bad seed
    // entries warn and never block startup.
    let seed_warnings = crate::add_dir::seed_additional_dirs(
        &agent,
        &add_dirs,
        &config.as_ref().map_or_else(
            Vec::new,
            shadow_config::Config::workspace_additional_directories,
        ),
        trusted,
    );
    for line in &seed_warnings {
        err_out(format!("shadow: warning: {line}"));
    }
    let seeded_dirs = agent.tool_context().additional_dirs().get();
    if !seeded_dirs.is_empty() {
        let prompt = rebuild_prompt_for_late_toolset(&agent, &prompt_layers);
        agent.toolset_changed_rebuild(prompt);
        if let Some(sid) = &session_id
            && let Err(e) =
                crate::add_dir::persist_workspace_dirs_snapshot(&store, sid, &seeded_dirs)
        {
            err_out(format!("shadow: warning: {e}"));
        }
    }
    // Contract 012 事件流 (review finding MC-4): the wiring failures ride
    // into the session as soon as it exists — before the prompt batch, so a
    // resume reconstructs the failure ahead of the turn. rpc/serve have no
    // rollout session at wiring time (rpc owns none, contract 065; serve's
    // are per-connection and postdate the wiring): their stderr warning
    // face is the observable surface there.
    if let Some(sid) = &session_id {
        append_wiring_error_events(&store, sid, &mcp_wiring_warnings);
    }
    // Contract 174 revision (2026-09-24): the resolved session identity
    // feeds the task store face; the reminder switch and the 30-day
    // retention sweep ride the shared assembly helper.
    wired_context.set_session_id(session_id.clone());
    crate::run::apply_task_store_assembly(&mut agent, config.as_ref(), &cwd).await;
    // A failed --resume exits after the diagnostic at the CLASSIFIED exit
    // code: selection-stage refusals and this late failure are the same
    // resume refusal, so every face wears 2 (interactive already does; the
    // former exit 1 made one input a three-way code matrix across faces
    // and refusal stages — 6f5c037 review F-4). A failed create only
    // downgrades persistence (the turn still runs).
    if resume.is_some() && session_id.is_none() {
        return ExitCode::from(2);
    }
    // REQ-SHADOW-047-CLI: the diagnostics assembly binds the resolved
    // session (the metrics file and incident bundles name it; alerts go to
    // the diagnostics log and stderr, never the session JSONL); the guard
    // lives to the end of `run` — its Drop stops the sampler task.
    let _diag = crate::diag::assemble_headless(&diag_inputs, session_id.clone(), true, debug);
    // Contract 160/180 (2026-09-23): the turn-end dream arm's gate inputs
    // and lifecycle sink ride the session identity resolved above (the
    // non-interactive gate keeps both arms off unless
    // auto_extract_noninteractive is set — user decision).
    if let Some(recaller) = &recaller {
        crate::wire_memory_session(recaller, &store, session_id.clone(), None);
    }
    attach_resolved_compaction_inputs(&mut agent, session_id.as_deref(), session_events.as_deref());
    // Submit the prompt through the single entry: inject plus the matching
    // UserPrompt event in one call (contract 076). Contract 160 (2026-11-03
    // revision): the selector starts here and the TURN LOOP injects its
    // payload at the next request head, so a one-shot run sees it inside
    // this same turn instead of after it.
    if let Some(recaller) = recaller.as_ref() {
        let _started = recaller.start_recall_prefetch(&agent, &prompt);
    }
    // REQ-SHADOW-054-EXPAND: `shadow run -p "…@file…"` folds the mentioned
    // files in through the SAME assembly the interactive loop uses. `-p` is a
    // one-shot turn and nothing expands the line first, so the operator's
    // typed line is the base of the model text.
    let expansion = crate::mention::expand_mentions(agent.tool_context(), &prompt, &prompt).await;
    for warning in &expansion.warnings {
        err_out(format!("shadow: {warning}"));
    }
    // The model text carries the folded blocks; the operator's line rides
    // `display_text` so a resumed session replays what was typed, never the
    // file body. The interactive face makes the same call (REQ-SHADOW-054-CLI).
    let display = crate::mention::display_text_for(&prompt, expansion.expanded);
    let prompt_event = match agent.submit_prompt_parts(
        &expansion.model_text,
        display,
        "",
        expansion.images,
        false,
    ) {
        Ok(event) => event,
        Err(e) => {
            // Contract 160 (2026-11-03 revision): the selector started just
            // above for a prompt that was never accepted — close it out, or it
            // settles against words no turn will ever carry.
            if let Some(recaller) = recaller.as_ref() {
                recaller.finish_recall_prefetch();
            }
            return fail(json, &e.to_string(), 2);
        }
    };
    // C2: a REAL operator submission re-arms the unattended completion chain —
    // the same reset the interactive host's `rewake_chain.store(0)` performs.
    // Without it the counter would only ever climb within one process.
    if let Some(runner) = agent.tool_context().subagent() {
        runner.reset_completion_chain();
    }
    // Contract 160 (2026-09-23 revision): the prose gate arms on real user
    // input — a prompt of >=3 words enables the next due derivation.
    if let Some(recaller) = &recaller {
        recaller.note_user_prompt(&prompt).await;
    }
    // Record the prompt in the session so a later --resume can restore it and
    // the audit projection includes the user's input. Contract 193: the
    // turn checkpoint rides the SAME batch immediately before the prompt —
    // through `append_batch`, the one path that applies the version
    // downgrade discipline (a single-event `append` would write the v15
    // kind into a pre-v15 header file).
    if let Some(sid) = &session_id {
        // The single persistence prefix (contract 193 review): the turn's
        // file checkpoint when active, then the prompt — shared with the
        // interactive and serve faces so the three cannot drift.
        let batch = shadow_core::filehistory::checkpoint_prompt_batch(
            agent.tool_context().file_history(),
            &prompt_event,
        );
        if let Err(e) = store.append_batch(sid, &batch) {
            persisted = false;
            err_out(format!("shadow: warning: failed to persist prompt: {e}"));
        }
    }
    let mut events = match agent.run_turn().await {
        Ok(events) => events,
        Err(e) => {
            // Finding 16 (2026-10-20): fail_turn exits BEFORE the completion
            // drain below, so a child that finished during the failed turn —
            // or one still running — would vanish without a word. Name what
            // is stranded; the process is already on its way out.
            let (queued, pending) = agent
                .tool_context()
                .subagent()
                .map(|runner| (runner.queued_completions(), runner.pending_background()))
                .unwrap_or_default();
            if let Some(line) = stranded_delegation_warning(queued, pending) {
                err_out(line);
            }
            // Contract 160 (2026-11-03 revision): the failed turn closes its
            // recall slot too — an orphaned selector would otherwise be
            // joined by nothing and dropped only at process exit.
            if let Some(recaller) = recaller.as_ref() {
                recaller.finish_recall_prefetch();
            }
            return fail_turn(
                json,
                &store,
                session_id.as_deref(),
                &agent,
                &e,
                lsp_manager.as_ref(),
            )
            .await;
        }
    };
    // Detached delegations (2026-10-19): `run` is turn-driven, so it delivers
    // completions at its own turn boundary and drives follow-up turns while
    // children are still running. Without this a `task background` here would
    // be an orphan — which is why the tool refuses the flag on a runner with
    // no wake source; this loop is what makes the flag legal.
    //
    // The drain comes FIRST, before the pending check (2026-10-19 review
    // fix): a child publishes its completion and THEN decrements the counter,
    // so the last child to finish leaves `pending == 0` with its result still
    // queued. A guard on `pending > 0` therefore skipped the drain in the
    // single-background-child case — the one every `run` invocation with the
    // flag actually hits — and the result was dropped exactly as the blocking
    // path's loss shape did. The loop now exits only when a drain found
    // nothing AND no child is still running.
    loop {
        let delivery =
            shadow_core::subagent::deliver_delegation_completions(&mut agent, &mut events);
        for line in delivery.failure_lines() {
            err_out(format!("shadow: warning: {line}"));
        }
        // C2 chain gate: past the unattended-hop cap the drain refused WITHOUT
        // taking the queue, so stop driving turns here — the results wait for
        // the operator's next submission instead of feeding an unattended
        // loop. The refusal is named, never silent.
        if delivery.chain_refused > 0 {
            err_out(format!(
                "shadow: warning: {} background delegation completion(s) held back — {} \
                 consecutive turns were driven by completions alone; submit again to deliver them",
                delivery.chain_refused,
                shadow_core::subagent::MAX_UNATTENDED_COMPLETION_CHAIN,
            ));
            break;
        }
        if delivery.delivered == 0 {
            if agent
                .tool_context()
                .subagent()
                .is_none_or(|runner| runner.pending_background() == 0)
            {
                break;
            }
            // Wait for at least one child to finish (the notify is armed by
            // the production funnel). A timeout keeps a wedged child from
            // pinning the process forever; the next iteration re-checks.
            let notify = agent
                .tool_context()
                .subagent()
                .and_then(|runner| runner.completion_notify_internal());
            if let Some(notify) = notify {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), notify.notified())
                    .await;
            } else {
                // A bare runner has no wake source: poll at a low rate
                // instead of spinning this loop until the child lands.
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            continue;
        }
        // A delivered completion rides the next request's tail: drive one
        // more turn so the model actually reads it.
        match agent.run_turn().await {
            Ok(mut follow_up) => events.append(&mut follow_up),
            Err(e) => {
                err_out(format!(
                    "shadow: warning: background delegation turn failed: {e}"
                ));
                break;
            }
        }
    }
    // Contract 160: a successful turn feeds the auto-memory observer
    // (fire-and-forget; the derivation itself never blocks this path).
    if let Some(recaller) = &recaller {
        recaller.observe(&agent, &events).await;
        // Contract 160 (2026-11-03 revision): the payload is no longer
        // appended here — the turn loop injected it at a request head, so it
        // already sits inside `events` in conversation order. Only the
        // close-out remains: abort a selector that never settled.
        recaller.finish_recall_prefetch();
    }
    // Contract 184 F4 revision (exit reap): before the final persistence,
    // reap completed / cancelled background hook dispatches and fold their
    // failure records into the same batch — a background failure never dies
    // with the process (CC finalizePendingAsyncHooks parity). Exit-path
    // only: the turn flow and 013's fire-and-forget faces are untouched.
    // Contract 204 exit arm: the single teardown point (reap_lsp).
    reap_lsp(lsp_manager.as_ref()).await;
    // 187-F14: the reap batch's turn id is parent-attributed from the loop's
    // own counter, not inferred from `events` — a delegation-failing turn's
    // tail can be a child-attributed record whose turn id is a subagent_id,
    // which would misattribute the hook failure to that subagent.
    // REQ-SHADOW-041: the asyncrewake completions join the same harvest —
    // EVERY completion (blocking or not) persists as a `hook_rewake` event;
    // run has no next-turn semantics, so nothing wakes here.
    let exit_kinds: Vec<EventKind> = agent.exit_background_harvest();
    let mut exit_reap: Vec<shadow_protocol::Event> = exit_kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            agent.parent_envelope(events.last().map_or(1, |e| e.seq + 1) + index as u64, kind)
        })
        .collect();
    events.append(&mut exit_reap);
    // Persist the produced events to the session (append-only, one pass so a
    // long session is not re-scanned once per event). The recall event rides
    // the same batch AFTER the turn events.
    if let Some(sid) = &session_id
        && let Err(e) = store.append_batch(sid, &events)
    {
        persisted = false;
        err_out(format!("shadow: warning: failed to persist events: {e}"));
    }
    if json {
        let text = assistant_text(&events);
        let report = serde_json::json!({
            "ok": true,
            "session_id": session_id,
            "persisted": persisted,
            "text": text,
            "events": events
        });
        out(serde_json::to_string(&report).expect("report serializes"));
    } else {
        let text = assistant_text(&events);
        if !text.is_empty() {
            out(text);
        }
        let session_label = match session_id.as_deref() {
            Some(id) => format!("session {id}"),
            None => "no session".to_owned(),
        };
        err_out(format!(
            "shadow: turn completed ({session_label}, {} events)",
            events.len()
        ));
    }
    // Contract 174 revision: the run's session-close boundary runs the
    // auto-clear sweep — a fully-completed list (dwell satisfied) clears;
    // open work stays on disk for a resume of the same session. The
    // sweep+path composition is the interactive helper (one close-arm
    // source for both entries).
    if let Some(sid) = &session_id {
        // Contract 230 review fix: the sweep anchors at the session root.
        crate::interactive::sweep_session_tasks(agent.tool_context().task_root(), sid);
    }
    // Contract 229: the host-produced session_end hook for the headless
    // run's session (the interactive funnel shares this helper).
    if session_id.is_some() {
        crate::run::fire_session_end_hook(&agent).await;
    }
    // Contract 160 exit arm (180 revision): drain in-flight extractions
    // under the configured deadline (surfacing the session's gate-denial
    // diagnostics), then run the LLM dream reflection when the operator
    // opted in, under its own `dream_timeout_secs` deadline. Both ride AFTER
    // the report — a memory write must never delay the answer's visibility.
    if let Some(recaller) = &recaller {
        exit_drain_memory(recaller, Some(&agent)).await;
        if recaller.settings().auto_dream_on_exit {
            // The exit dream rides the session store when a session exists:
            // the audit export sees the DreamStarted{trigger:"exit"} /
            // DreamFinished pair (contract 180 second revision).
            run_exit_dream(
                recaller,
                Some(&agent),
                session_id.as_deref().map(|sid| (&store, sid)),
            )
            .await;
        }
    }
    // Contract 192 auto-title (headless face): the first turn of a fresh
    // session generates the 3-7 word title BEFORE the process exits — the
    // awaited shape, because a spawned task would die with the runtime and
    // the title would silently never land. Contract 207: the side-channel
    // request is a background prefetch — the profile-aware wrapper owns
    // the Minimal gate (zero requests; the session keeps its id-first
    // naming, the /resume selector's existing no-title row shape).
    if fresh_session
        && persisted
        && let Some(sid) = session_id.as_deref()
    {
        let tail = shadow_core::agent::conversation_tail_text(agent.messages());
        maybe_auto_title_for_profile(
            agent.provider_handle(),
            store.clone(),
            sid.to_owned(),
            tail,
            effective_profile,
        )
        .await;
    }
    ExitCode::SUCCESS
}

/// Generates and persists the automatic session title (contract 192): one
/// side-channel request on the SAME provider handle, skipped when any
/// title already exists (the user-wins rule — the check re-reads the file
/// so a `/rename` racing the spawn still wins), silent on every failure
/// (a failed title must never surface as a session event or a notice).
/// The task-store assembly face shared by every entry (contract 174
/// revision, 2026-09-25 cleanup): the reminder switch and the 30-day
/// retention sweep ride ONE helper — run, interactive, serve and the rpc
/// identity wiring all call it, so the two faces cannot drift. The sweep
/// runs OFF the async worker (contract 052's spawn_blocking discipline);
/// a swept failure never fails the session.
pub(crate) async fn apply_task_store_assembly(
    agent: &mut shadow_core::agent::AgentLoop,
    config: Option<&shadow_config::Config>,
    cwd: &std::path::Path,
) {
    agent
        .set_task_reminder_enabled(config.is_none_or(shadow_config::Config::todo_reminder_enabled));
    let sweep_cwd = cwd.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        shadow_core::builtin::TaskStore::retention_sweep(
            &sweep_cwd,
            shadow_core::builtin::TASK_RETENTION,
            chrono::Utc::now(),
            None,
        )
    })
    .await;
}

pub(crate) async fn maybe_auto_title(
    provider: std::sync::Arc<dyn shadow_provider::Provider>,
    store: shadow_rollout::SessionStore,
    session_id: String,
    tail: String,
) {
    if matches!(store.session_title(&session_id), Ok(Some(_))) {
        return;
    }
    let Ok(title) =
        shadow_core::agent::generate_session_title(provider, &tail, Some(&session_id)).await
    else {
        return;
    };
    let event = shadow_protocol::Event {
        seq: 0,
        ts: shadow_core::agent::session_clock().now(),
        turn_id: "title".to_owned(),
        kind: shadow_protocol::EventKind::SessionTitleSet {
            title,
            source: shadow_protocol::TITLE_SOURCE_AUTO.to_owned(),
        },
        origin: None,
    };
    let _ = store.append_batch(&session_id, &[event]);
}

/// [`maybe_auto_title`] under an explicit startup profile (contract 207):
/// Minimal starts zero background prefetch — the side-channel LLM request
/// never exists, so the session keeps its id-first naming and the /resume
/// selector renders its existing no-title row shape (contract 192's
/// degradation, nothing new). Full delegates unchanged.
pub(crate) async fn maybe_auto_title_for_profile(
    provider: std::sync::Arc<dyn shadow_provider::Provider>,
    store: shadow_rollout::SessionStore,
    session_id: String,
    tail: String,
    startup_profile: shadow_protocol::StartupProfile,
) {
    if startup_profile.is_minimal() {
        return;
    }
    maybe_auto_title(provider, store, session_id, tail).await;
}

/// Surfaces the extraction diagnostic trail on stderr (contract 160's
/// "denials leave a trace" promise): one line per entry, capped per KIND so a
/// runaway extractor cannot flood the terminal.
///
/// The two kinds carry DIFFERENT labels (operator report 2026-10-23): a gate
/// denial means "something the extractor tried was blocked", while a settle
/// diagnostic means "the store's index rebuild refused or evicted a line" —
/// printing the latter as `memory extraction denied:` told the operator about
/// a permission problem that never happened.
///
/// Both kinds pass the memory injection hygiene face plus a length clip. The
/// denial body is the model's own tool-call text (a bash command line it
/// composed), so it can carry control characters, tag shapes, or an entire
/// pasted file; without the clip the terminal and any log capture absorb
/// whatever the model emitted.
pub(crate) fn report_extraction_denials(denials: &[shadow_core::memory::MemoryTrailLine]) {
    use shadow_core::memory::MemoryTrailLine;

    /// Per-kind cap: each kind is capped separately, so ten denials cannot
    /// hide the settle diagnostics behind them.
    const MAX_REPORTED_PER_KIND: usize = 10;
    /// The clip bound for one reported line. The settle face already clips
    /// its own parse reason at 200 chars; this bound covers the denial face,
    /// whose body is an arbitrary model-composed command line.
    const MAX_LINE_CHARS: usize = 500;

    let mut seen = [0_usize; 2];
    let mut suppressed = [0_usize; 2];
    for line in denials {
        let (kind, label) = match line {
            MemoryTrailLine::Denied(_) => (0, DENIED_TRAIL_LABEL),
            MemoryTrailLine::Settled(_) => (1, SETTLED_TRAIL_LABEL),
        };
        if seen[kind] < MAX_REPORTED_PER_KIND {
            seen[kind] += 1;
            err_out(format!(
                "{label}: {}",
                clip_memory_trail_text(line.text(), MAX_LINE_CHARS)
            ));
        } else {
            suppressed[kind] += 1;
        }
    }
    for (kind, count) in suppressed.iter().enumerate() {
        if *count == 0 {
            continue;
        }
        let label = if kind == 0 {
            "extraction denial line(s)"
        } else {
            "memory settle diagnostic line(s)"
        };
        err_out(format!("shadow: warning: {count} more {label} suppressed"));
    }
}

/// The gate-DENIAL stderr label: something the extractor tried was blocked by
/// the memory gate. Distinct from [`SETTLED_TRAIL_LABEL`] on purpose — the
/// two kinds were once collapsed into one "memory extraction denied:" line,
/// which reported a permission problem for a settle diagnostic that had
/// nothing to do with permissions (operator report 2026-10-23).
pub(crate) const DENIED_TRAIL_LABEL: &str =
    "shadow: warning: memory extraction requested a denied tool call";

/// The SETTLE-diagnostic stderr label: the store's index rebuild kept a file
/// unindexed, or evicted an index line. No permission is involved.
pub(crate) const SETTLED_TRAIL_LABEL: &str =
    "shadow: warning: memory store settled with a diagnostic";

/// The hygiene + clip face for one reported trail line: the memory
/// injection sanitizer (invisible/control characters stripped, tag shapes
/// neutralized) then a display-cell clip (CJK-safe — shadow-tui's width
/// single source, never a codepoint count).
fn clip_memory_trail_text(text: &str, max_cells: usize) -> String {
    let clean = shadow_core::memory::sanitize_trail_text(text);
    shadow_tui::render::truncate_width(&clean, max_cells)
}

/// The exit-face memory drain, single-sourced (contract 162 graceful-
/// shutdown revision, review L-1): awaits the in-flight extraction and
/// dream arms under their own configured budgets — `extract_drain_timeout_secs`
/// for extraction, the pass's own `dream_timeout_secs` + settle grace for
/// the dream — then surfaces the session's gate-denial diagnostics on
/// stderr. The `run` exit arm passes the live loop (a pending-marker
/// trailing run forks its prompt cache); the serve shutdown arm passes
/// `None` (no live handle survives the assembly there — markers that never
/// started left no events, so nothing can dangle); an embedded SDK host
/// drives the same point through
/// [`shadow_core::memory::MemoryRecaller::drain`] directly.
pub(crate) async fn exit_drain_memory(
    recaller: &shadow_core::memory::MemoryRecaller,
    agent: Option<&shadow_core::agent::AgentLoop>,
) {
    let denials = recaller.drain(agent).await;
    report_extraction_denials(&denials);
}

/// The exit-time dream consolidation (contract 160; 180 second revision):
/// the LLM reflection pass under the consolidate lock, bounded by the
/// operator's `dream_timeout_secs` (a slow reflection never wedges the exit
/// path). The deadline lives INSIDE the pass future — the reflection loop
/// checks it at every round head, self-terminates, runs the settle and
/// releases the lock through the RAII guard; the outer `timeout` below is a
/// pure backstop against a non-cooperative hang, and even DROPPING that
/// future releases the lock through the guard (the bare-timeout/drop shape
/// that leaked the lock is retired — review finding 1). The
/// DreamStarted{trigger:"exit"} / DreamFinished lifecycle pair lands in the
/// session store when the caller holds one (`session`) — the audit export
/// sees the exit dream on the run and interactive faces (contract 180
/// second revision, three-surface decision); stderr keeps the operator text
/// either way. A busy lock is a no-op, never an exit failure. `agent` is
/// the still-alive session when the caller holds one (the perfect fork
/// rides its prompt cache).
pub(crate) async fn run_exit_dream(
    recaller: &shadow_core::memory::MemoryRecaller,
    agent: Option<&shadow_core::agent::AgentLoop>,
    session: Option<(&shadow_rollout::SessionStore, &str)>,
) {
    // The started half is stamped BEFORE the pass (the turn-end and manual
    // arms' discipline, review L-3): the pair then reads as began-then-ended.
    let started_ts = shadow_core::agent::session_clock().now();
    // The cooperative deadline (the pass observes it internally); the outer
    // backstop adds one settle grace so the cooperative return — deadline
    // plus a real settle — always lands before the backstop drops anything.
    let deadline = tokio::time::Instant::now()
        + std::time::Duration::from_secs(recaller.settings().dream_timeout_secs);
    let outcome = tokio::time::timeout_at(
        deadline + std::time::Duration::from_secs(shadow_core::memory::DREAM_SETTLE_GRACE_SECS),
        shadow_core::memory::run_dream(
            recaller,
            agent,
            shadow_core::memory::DreamTrigger::Exit,
            shadow_core::memory::DreamLimits {
                deadline: Some(deadline),
                ..shadow_core::memory::DreamLimits::default()
            },
        ),
    )
    .await;
    // The typed report text is the core single source (the 2026-09-23
    // revision) — the turn-end arm's lifecycle summary shares it verbatim.
    let (ok, text) = shadow_core::memory::dream_report_text(&outcome);
    // The BACKSTOP arm's index repair (operator report 2026-10-23; the
    // turn-end arm's twin): an `Elapsed` here means the outer `timeout_at`
    // dropped the pass future, so its settle never ran while the reflection
    // may already have written topic files. Repaired before the text is
    // rendered, so the stderr line and the persisted lifecycle summary both
    // describe the store as it now stands.
    let text = match &outcome {
        Err(_elapsed) => format!(
            "{text}{}",
            shadow_core::memory::repair_index_after_backstop(recaller.store())
        ),
        Ok(_) => text,
    };
    err_out(format!("shadow: {text}"));
    // The lifecycle pair rides the session file (seq renumbered by the
    // append); `started_ts` was captured before the pass began, so the
    // record reflects when the exit dream actually started, not when it
    // ended (review L-3: the old post-pass evaluation stamped both halves
    // at the end, contradicting the pair's own semantics).
    if let Some((store, session_id)) = session {
        let pair = shadow_core::memory::report_lifecycle_pair(
            started_ts,
            shadow_core::memory::DreamTrigger::Exit.as_str(),
            ok,
            &text,
        );
        let _ = store.append_batch(session_id, &pair);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_memory_trail_labels_distinguish_denial_from_settle() {
        // Operator report 2026-10-23: every drain line used to print as
        // "memory extraction denied:", so a settle diagnostic about a file
        // with no frontmatter read as a permission denial that never
        // happened. The render faces must keep the two kinds apart — this
        // pins the labels so a future edit cannot collapse them again.
        use shadow_core::memory::MemoryTrailLine;
        let trail = [
            MemoryTrailLine::Denied("write /tmp/escaped.md".to_owned()),
            MemoryTrailLine::Settled("broken: no frontmatter block".to_owned()),
        ];
        // The two labels are distinct CONSTANTS the render face emits. They
        // are asserted directly (not via a source scan: a scan matches its
        // own assertion text, which makes the check unfalsifiable).
        assert_ne!(
            super::DENIED_TRAIL_LABEL,
            super::SETTLED_TRAIL_LABEL,
            "the two kinds must not share one label"
        );
        assert!(
            super::DENIED_TRAIL_LABEL.contains("denied tool call"),
            "the denial label names the blocked action: {}",
            super::DENIED_TRAIL_LABEL
        );
        assert!(
            super::SETTLED_TRAIL_LABEL.contains("settled"),
            "the settle label names settling, not a permission problem: {}",
            super::SETTLED_TRAIL_LABEL
        );
        assert!(
            !super::SETTLED_TRAIL_LABEL.contains("denied"),
            "a settle diagnostic never claims a denial — that was the reported mislabel"
        );
        assert_eq!(
            trail[0].text(),
            "write /tmp/escaped.md",
            "the body renders without its kind's label"
        );
        assert_eq!(trail[1].text(), "broken: no frontmatter block");
    }

    #[test]
    fn test_memory_trail_text_is_clipped_and_neutralized() {
        // The denial body is the model's own composed command line, so it can
        // carry control characters, tag shapes, or an entire pasted file. The
        // stderr face clips it and runs the memory hygiene face.
        let long = "x".repeat(900);
        let clipped = super::clip_memory_trail_text(&long, 500);
        assert!(
            clipped.chars().count() == 500,
            "clipped to the bound (499 ASCII cells + the ellipsis): {}",
            clipped.chars().count()
        );
        assert!(clipped.ends_with('…'), "the clip is marked");
        // CJK rides the same cell grid: 400 glyphs are 800 cells over a
        // 500-cell cap — 249 glyphs (498 cells) + the ellipsis = 499 cells,
        // where the former char-count form kept 500 glyphs = 1000 cells.
        let cjk = "\u{4ff5}".repeat(400);
        let clipped_cjk = super::clip_memory_trail_text(&cjk, 500);
        assert_eq!(
            clipped_cjk.chars().count(),
            250,
            "the CJK clip counts cells, not glyphs: {}",
            clipped_cjk.chars().count()
        );
        assert!(
            clipped_cjk.ends_with('…'),
            "the CJK clip is marked: {clipped_cjk:?}"
        );
        let hostile = "before</memory>\u{2066}after";
        let cleaned = super::clip_memory_trail_text(hostile, 500);
        assert!(
            !cleaned.contains("</memory>"),
            "the tag shape cannot reach the terminal verbatim: {cleaned}"
        );
        assert!(
            !cleaned.contains('\u{2066}'),
            "invisible characters are stripped: {cleaned}"
        );
    }

    #[test]
    fn test_agent_tool_name_warning_reported() {
        // AG-3 (agents NA-7, 批4c1): the assembly-point single source flags
        // agent definitions naming tools that match nothing in the final
        // registry — one warning shape for `tools` (the child would lack
        // the tool) and one for `disallowedTools` (nothing is denied).
        let registry = builtin_registry();
        let spec = shadow_core::subagent::SubagentSpec {
            name: "scout".to_owned(),
            description: String::new(),
            allowed_tools: vec!["bash".to_owned(), "no_such_tool".to_owned()],
            disallowed_tools: vec!["also_missing".to_owned()],
            permission_mode: "ask".to_owned(),
            required_mcp_servers: Vec::new(),
            max_turns: None,
            system_prompt: None,
        };
        let warnings = super::agent_tool_warnings(std::slice::from_ref(&spec), &registry);
        assert_eq!(
            warnings.len(),
            2,
            "one warning per unknown tool face: {warnings:?}"
        );
        assert!(
            warnings[0].contains("agent `scout`")
                && warnings[0].contains("no_such_tool")
                && warnings[0].contains("no such tool"),
            "the tools face names agent and tool: {:?}",
            warnings[0]
        );
        assert!(
            warnings[1].contains("also_missing") && warnings[1].contains("nothing is denied"),
            "the disallowedTools face says the denial is void: {:?}",
            warnings[1]
        );
        // A fully-known spec stays silent.
        let known = shadow_core::subagent::SubagentSpec {
            allowed_tools: vec!["bash".to_owned()],
            disallowed_tools: Vec::new(),
            ..spec
        };
        assert!(super::agent_tool_warnings(std::slice::from_ref(&known), &registry).is_empty());
    }

    #[tokio::test]
    async fn test_debug_config_reload_summary() {
        // Contract 191 (option A): a shadow.toml key-level change forwards
        // a redacted config_reload DebugTrace through the live-only handle
        // — the full diff→trace chain, secret values masked.
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", Vec::new()));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let _agent = AgentLoop::new(provider, registry, context);
        let sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
            shadow_debug::DebugLevel::Trace,
        ));
        super::forward_config_reload_trace(
            &(std::sync::Arc::clone(&sink) as shadow_debug::SinkHandle),
            Some("model = \"gpt-5\"\napi_key = \"sk-old\"\n"),
            "model = \"gpt-6\"\napi_key = \"sk-new\"\n",
        );
        let rows = sink.rows();
        let row = rows.first().expect("the reload row reaches the sink");
        assert_eq!(row.channel(), shadow_debug::DebugChannel::Loop);
        let message = row.message();
        assert!(message.contains("model=\"gpt-6\""), "{message}");
        assert!(
            message.contains("api_key=\"<redacted>\""),
            "credential masked: {message}"
        );
        assert!(!message.contains("sk-new") && !message.contains("sk-old"));
    }

    #[test]
    fn test_stranded_delegation_warning() {
        // Finding 16 (2026-10-20): the fail path's loss diagnostic — silent
        // when nothing is stranded, names both counts otherwise.
        assert!(
            super::stranded_delegation_warning(0, 0).is_none(),
            "nothing stranded, no diagnostic"
        );
        let line = super::stranded_delegation_warning(2, 1).expect("stranded work is named");
        assert!(
            line.contains("2 undelivered") && line.contains("1 still-running"),
            "the line names both counts: {line}"
        );
        let only_pending = super::stranded_delegation_warning(0, 3).expect("pending alone warns");
        assert!(
            only_pending.contains("0 undelivered") && only_pending.contains("3 still-running"),
            "a child still running at exit is named too: {only_pending}"
        );
        // The wiring: the failed-turn arm emits the diagnostic BEFORE the
        // failure report, so the loss is named even as the process exits.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source = std::fs::read_to_string(root.join("src/run.rs")).expect("source reads");
        let production = source
            .find("mod tests {")
            .map_or(source.as_str(), |pos| &source[..pos]);
        let arm_start = production
            .find("let mut events = match agent.run_turn().await")
            .expect("the run-turn match exists");
        let arm = &production[arm_start..production.len().min(arm_start + 1500)];
        let diagnostic = arm
            .find("stranded_delegation_warning(queued, pending)")
            .expect("the fail arm calls the diagnostic");
        let report = arm.find("return fail_turn(").expect("the fail arm reports");
        assert!(
            diagnostic < report,
            "the diagnostic precedes the failure report"
        );
    }

    #[test]
    fn test_config_reload_watcher_survives_quiet_period() {
        // Contract 191 review fix: the watcher thread must survive a quiet
        // period — the first cut read `next_change(..).is_some()`, which
        // treats a plain timeout as watcher death and kills the loop after
        // the first silent second. Sleep PAST that window, then a real
        // shadow.toml change must still forward a config_reload trace; a
        // sibling-file write must not (the path filter).
        pub(super) struct TempDirGuard {
            path: std::path::PathBuf,
        }
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cwd =
            std::env::temp_dir().join(format!("shadow-config-watch-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&cwd).expect("cwd creates");
        let _guard = TempDirGuard { path: cwd.clone() };
        let config_path = cwd.join("shadow.toml");
        std::fs::write(&config_path, "model = \"gpt-5\"\n").expect("baseline writes");

        let sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
            shadow_debug::DebugLevel::Trace,
        ));
        super::spawn_config_reload_debug_watcher(
            cwd.clone(),
            std::sync::Arc::clone(&sink) as shadow_debug::SinkHandle,
        );

        // The old-bug death window: one silent second.
        std::thread::sleep(std::time::Duration::from_millis(1200));
        std::fs::write(&config_path, "model = \"gpt-6\"\n").expect("change writes");

        let mut saw_reload = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if sink
                .rows()
                .iter()
                .any(|row| row.message().contains("model=\"gpt-6\""))
            {
                saw_reload = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(saw_reload, "the watcher survived the quiet period");

        // Path filter: a sibling file under the same watch root re-reads
        // nothing — no trace fires.
        std::fs::write(cwd.join("notes.md"), "not config\n").expect("sibling writes");
        let before = sink.len();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(900);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(sink.len(), before, "sibling-file churn forwards no trace");
    }
    /// The hermetic two-arg assembly the 158/159 test families drive: no
    /// store resolution, empty memory layer (fixtures must never touch the
    /// operator's real global memory directory). Production entries call
    /// the memory-aware helper instead.
    fn apply_project_instructions(agent: &mut AgentLoop, config: Option<&shadow_config::Config>) {
        super::apply_project_instructions_with_globals(
            agent,
            config,
            shadow_instructions::InstructionLoader::platform_global_dir(),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
    }

    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use chrono::Utc;
    use shadow_core::PermissionGate as _;
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::builtin::builtin_registry;
    use shadow_core::toolkit::ToolContext;
    use shadow_protocol::{Event, EventKind, StartupProfile, ToolResultRef};
    use shadow_provider::openai::EffortLevel;

    use super::{
        apply_session_limits, assistant_text, build_provider_for_profile,
        discover_agent_specs_for_profile, flag_state_from, lua_fs_roots_paths,
        lua_limits_from_settings, reconstruct_messages, reconstruct_messages_stamped,
        resolve_effort, wire_lua_into_registry, wire_lua_into_registry_with_global_dir,
    };

    /// A guarded temp working directory removed on drop (contract 040).
    pub(super) struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new() -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("shadow-cli-run-tests-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).expect("dir creates");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    pub(super) fn temp_dir() -> (PathBuf, TempDirGuard) {
        let guard = TempDirGuard::new();
        (guard.path.clone(), guard)
    }

    #[test]
    fn test_skills_rescan_roots_scan_global_tier_once() {
        // 2026-10-03 review F-7: the global skills tier is identical for
        // every root, so it rides the FIRST root only — the error count and
        // the discovery set match the single-root scan exactly (the pre-fix
        // shape multiplied both by the root count, one identical "skill
        // skipped" line per root).
        let (cwd, _guard) = temp_dir();
        let extra = tempfile::tempdir().expect("additional root");
        let global = tempfile::tempdir().expect("global dir");
        let skill_dir = global.path().join("shared-skill");
        std::fs::create_dir_all(&skill_dir).expect("skill dir");
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: shared-skill\ndescription: shared\n---\nbody\n",
        )
        .expect("skill file");
        // A BAD global skill: the per-root duplication the test must catch
        // (an all-good fixture makes the error accounting vacuously equal).
        let broken_dir = global.path().join("broken-skill");
        std::fs::create_dir_all(&broken_dir).expect("broken skill dir");
        std::fs::write(broken_dir.join("SKILL.md"), "no frontmatter here\n")
            .expect("broken skill file");
        let roots = [cwd.clone(), extra.path().to_path_buf()];
        let global_path = global.path().to_path_buf();
        let merged = super::skills_rescan_roots(&roots, Some(&global_path), true);
        let single = super::skills_rescan(&cwd, Some(global_path), true);
        assert_eq!(
            merged.errors, single.errors,
            "the global tier's errors appear once, not per root: {:?} vs {:?}",
            merged.errors, single.errors
        );
        assert!(
            !merged.errors.is_empty(),
            "test precondition: the broken skill really errors (a vacuous \
             fixture cannot catch per-root duplication)"
        );
        let shared: Vec<_> = merged
            .skills
            .iter()
            .filter(|skill| skill.name == "shared-skill")
            .collect();
        assert_eq!(shared.len(), 1, "the global skill is discovered once");
    }

    #[test]
    fn test_compose_prompt_empty_main_chain_takes_layer_verbatim() {
        // 2026-10-03 review F-22: an empty frozen chain takes the additive
        // tail verbatim — no orphan blank line ahead of the layer inside
        // the <project-context> marker (the "\n\n" join is only for a
        // NON-empty main chain).
        let context = shadow_core::ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        context
            .additional_context()
            .set("# Project instructions from /added\n\nrule".to_owned());
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let provider: std::sync::Arc<dyn shadow_provider::Provider> =
            std::sync::Arc::new(shadow_core::agent::ScriptedProvider::new("m", Vec::new()));
        let agent = shadow_core::agent::AgentLoop::new(provider, registry, Arc::new(context));
        let composed = super::compose_session_prompt(
            &agent,
            shadow_protocol::StartupProfile::Full,
            "",
            "",
            "",
            "",
            "",
        );
        assert!(
            composed.contains(
                "<project-context>\n# Project instructions from /added\n\nrule\n</project-context>"
            ),
            "the layer renders with no leading blank line: {composed}"
        );
    }

    /// Loads a config from `dir`'s `shadow.toml` with an empty environment, so
    /// the test is isolated from the real process env and global config.
    fn loader(dir: &Path) -> shadow_config::Config {
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir)
            .load()
            .expect("config loads")
    }

    /// EP-1 (2026-10-04 third-party review): the project layer can never
    /// set security keys (contract 052/008 — only the trusted gitignored
    /// `.shadow.local/`, managed, global and env layers can). Tests that
    /// exercise a live provider endpoint override write the override into
    /// the trusted local layer instead.
    fn loader_trusted_local(dir: &Path, local_toml: &str) -> shadow_config::Config {
        let local = dir.join(".shadow.local");
        std::fs::create_dir_all(&local).expect("creates local dir");
        std::fs::write(local.join("shadow.toml"), local_toml).expect("writes local toml");
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir)
            .with_project_trust(true)
            .load()
            .expect("config loads")
    }

    #[test]
    fn test_resolve_effort_levels() {
        for (raw, expected) in [
            ("low", Some(EffortLevel::Low)),
            ("high", Some(EffortLevel::High)),
            ("max", Some(EffortLevel::Max)),
        ] {
            let (dir, _guard) = temp_dir();
            std::fs::write(
                dir.join("shadow.toml"),
                format!("[effort]\ndefault = \"{raw}\"\n"),
            )
            .expect("writes shadow.toml");
            let config = loader(&dir);
            assert_eq!(
                resolve_effort(Some(&config)),
                Ok(expected),
                "effort.default={raw} parses to its tier"
            );
        }
        // An explicit `medium` is behaviorally identical to unset on every
        // adapter (contract 135), so it resolves to `None` like the built-in
        // default it mirrors.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[effort]\ndefault = \"medium\"\n")
            .expect("writes shadow.toml");
        let config = loader(&dir);
        assert_eq!(resolve_effort(Some(&config)), Ok(None));
    }

    #[test]
    fn test_resolve_effort_unset_is_none() {
        let (dir, _guard) = temp_dir();
        let config = loader(&dir);
        assert_eq!(resolve_effort(Some(&config)), Ok(None));
        assert_eq!(resolve_effort(None), Ok(None));
    }

    #[test]
    fn test_build_provider_rejects_invalid_effort() {
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[effort]\ndefault = \"ultra\"\n")
            .expect("writes shadow.toml");
        let config = loader(&dir);
        let error = build_provider_for_profile(None, Some(&config), None, StartupProfile::Full)
            .expect_err("a mistyped tier fails at startup");
        assert!(error.contains("effort"), "error names the key: {error}");
    }

    #[test]
    fn test_image_result_roundtrip_resume_visible() {
        // Contract 181: an image tool result persisted to the session JSONL
        // (the Image reference form) reconstructs a parts-face tool message
        // on resume — the resumed prefix carries the same bytes the provider
        // already saw.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::ToolCall {
                        call_id: "call-i".to_owned(),
                        tool_name: "read".to_owned(),
                        arguments: serde_json::json!({ "path": "logo.png" }),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::ToolResult {
                        notice: None,
                        duration_ms: None,
                        call_id: "call-i".to_owned(),
                        ok: true,
                        tool_name: Some("read".to_owned()),
                        budget_kind: Some("image".to_owned()),
                        reference: shadow_protocol::ToolResultRef::Image {
                            kind: shadow_protocol::ImageRefKind::Image,
                            media_type: "image/png".to_owned(),
                            data: "aGVsbG8=".to_owned(),
                            text: String::new(),
                            width: None,
                            height: None,
                        },
                    },
                ),
            )
            .expect("appends");
        let loaded = store.resume(&id).expect("resume loads");
        let messages = reconstruct_messages(&loaded.events);
        let tool_message = messages
            .iter()
            .find(|m| m.role == "tool" && m.content_parts.is_some())
            .expect("parts-face tool message rebuilt");
        assert!(
            tool_message
                .content_parts
                .as_ref()
                .expect("parts")
                .iter()
                .any(|p| p
                    .as_image()
                    .is_some_and(|(mt, data)| mt == "image/png" && data == "aGVsbG8=")),
            "the image part survives the roundtrip"
        );
    }

    #[test]
    fn test_hook_context_injected_persisted_and_replayed() {
        // Contract 184 F6 revision: the hook additional-context body
        // persists as a v10 event and the resume reconstruction replays it
        // verbatim — the live turn and the resumed session carry the same
        // conversation face (a resume that dropped it would change bytes
        // the provider already saw).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "original".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::HookContextInjected {
                        hook: "user_prompt_submit".to_owned(),
                        event: "user_prompt_submit".to_owned(),
                        content: "<system-reminder>hook context</system-reminder>".to_owned(),
                    },
                ),
            )
            .expect("appends");
        // wire v10: the injected-context record needs the CURRENT version.
        assert_eq!(
            EventKind::HookContextInjected {
                hook: String::new(),
                event: String::new(),
                content: String::new(),
            }
            .min_session_version(),
            10
        );
        assert!(
            EventKind::HookContextInjected {
                hook: String::new(),
                event: String::new(),
                content: String::new(),
            }
            .is_audit_event()
        );
        let loaded = store.resume(&id).expect("resume loads");
        let messages = reconstruct_messages(&loaded.events);
        let replayed = messages.iter().any(|m| {
            m.role == "user"
                && m.content.as_deref() == Some("<system-reminder>hook context</system-reminder>")
        });
        assert!(
            replayed,
            "the injected context replays verbatim after resume: {messages:?}"
        );
    }

    #[test]
    fn test_cli_uploaded_images_persist_and_resume_replays_parts() {
        // Contract 181 revision: an upload persists through the UserPrompt
        // event's additive `images` carrier and the resume reconstruction
        // rebuilds the parts-face user message — dropping the payloads would
        // mutate prefix bytes the provider already saw (cache-prefix first
        // law), and the resumed session would silently lose the image input.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "what is this".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: vec![shadow_protocol::UserImagePart {
                            media_type: "image/png".to_owned(),
                            data_base64: "aGVsbG8=".to_owned(),
                        }],
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::ToolCall {
                        call_id: "call-i".to_owned(),
                        tool_name: "read".to_owned(),
                        arguments: serde_json::json!({ "path": "logo.png" }),
                    },
                ),
            )
            .expect("appends");
        let loaded = store.resume(&id).expect("resume loads");
        let messages = reconstruct_messages(&loaded.events);
        let user_message = messages
            .iter()
            .find(|m| m.role == "user" && m.content_parts.is_some())
            .expect("parts-face user message rebuilt");
        assert!(
            user_message
                .content_parts
                .as_ref()
                .expect("parts")
                .iter()
                .any(|p| p
                    .as_image()
                    .is_some_and(|(mt, data)| mt == "image/png" && data == "aGVsbG8=")),
            "the uploaded image survives the resume roundtrip byte-identically"
        );
        assert!(
            user_message
                .content_parts
                .as_ref()
                .expect("parts")
                .iter()
                .any(|p| p.as_text() == Some("what is this")),
            "the text face rides the same parts message"
        );
    }

    fn event(seq: u64, turn_id: &str, kind: EventKind) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: turn_id.to_owned(),
            kind,
            origin: None,
        }
    }

    /// The stale-fixture ages, in seconds: the day math lives in plain
    /// integer consts so the `Duration` constructors take named paths —
    /// the readable form the units-choice lint asks for.
    const GC_STALE_SESSION_AGE_SECS: u64 = 40 * 24 * 60 * 60;
    const GC_STALE_BLOB_AGE_SECS: u64 = 48 * 60 * 60;

    #[test]
    fn test_gc_mark_shrinks_after_session_sweep() {
        // Contract 193 cleanup (2026-10-03): a blob referenced ONLY by an
        // expired session goes WITH the session — sessions sweep first, the
        // mark shrinks, the blob sweep then evicts the orphan; a blob the
        // ACTIVE session references survives the same pass.
        let (dir, _guard) = temp_dir();
        let shadow = dir.join(".shadow");
        let store = shadow_rollout::SessionStore::new(shadow.clone());
        let expired = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates expired");
        store
            .append(
                &expired,
                &event(
                    1,
                    "turn-1",
                    EventKind::FileCheckpoint {
                        source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                        files: vec![shadow_protocol::FileCheckpointEntry {
                            path: "src/doomed.rs".to_owned(),
                            hash: Some("d".repeat(64)),
                            mode: Some(0o644),
                        }],
                    },
                ),
            )
            .expect("checkpoint doom");
        let active = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates active");
        store
            .append(
                &active,
                &event(
                    1,
                    "turn-1",
                    EventKind::FileCheckpoint {
                        source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                        files: vec![shadow_protocol::FileCheckpointEntry {
                            path: "src/kept.rs".to_owned(),
                            hash: Some("e".repeat(64)),
                            mode: Some(0o644),
                        }],
                    },
                ),
            )
            .expect("checkpoint keep");
        let session_file = std::fs::OpenOptions::new()
            .write(true)
            .open(
                shadow
                    .join("sessions")
                    .join(shadow_rollout::session_file_name(&expired)),
            )
            .expect("opens session for times");
        session_file
            .set_times(std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::now()
                    - std::time::Duration::from_secs(GC_STALE_SESSION_AGE_SECS),
            ))
            .expect("backdates the expired session");
        let pool = shadow.join("file-history");
        std::fs::create_dir_all(&pool).expect("pool dir");
        for hash in ["d", "e"] {
            let path = pool.join(hash.repeat(64));
            std::fs::write(&path, vec![0u8; 64]).expect("blob stub");
            let blob_file = std::fs::File::open(&path).expect("opens the blob");
            blob_file
                .set_times(std::fs::FileTimes::new().set_modified(
                    std::time::SystemTime::now()
                        - std::time::Duration::from_secs(GC_STALE_BLOB_AGE_SECS),
                ))
                .expect("backdates the blob");
        }
        let outcome = crate::run_gc_pass(&store, Some(&active), true);
        assert_eq!(outcome.sessions.deleted, vec![expired.clone()]);
        assert!(
            !pool.join("d".repeat(64)).exists(),
            "the expired session's blob goes with it"
        );
        assert!(
            pool.join("e".repeat(64)).exists(),
            "the active session's blob survives"
        );
    }

    #[test]
    fn test_gc_dry_run_counts_match_wet() {
        // Contract 193 cleanup (2026-10-03 review F-3): the dry-run face
        // excludes the sessions it WOULD delete from the blob mark, so it
        // reports the same candidate set the wet run acts on — a stale
        // session's checkpoint blob is "would prune" material, not hidden
        // behind its still-present referrer.
        let (dir, _guard) = temp_dir();
        let shadow = dir.join(".shadow");
        let store = shadow_rollout::SessionStore::new(shadow.clone());
        let expired = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates expired");
        store
            .append(
                &expired,
                &event(
                    1,
                    "turn-1",
                    EventKind::FileCheckpoint {
                        source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                        files: vec![shadow_protocol::FileCheckpointEntry {
                            path: "src/doomed.rs".to_owned(),
                            hash: Some("f".repeat(64)),
                            mode: Some(0o644),
                        }],
                    },
                ),
            )
            .expect("checkpoint");
        let session_file = std::fs::OpenOptions::new()
            .write(true)
            .open(
                shadow
                    .join("sessions")
                    .join(shadow_rollout::session_file_name(&expired)),
            )
            .expect("opens session for times");
        session_file
            .set_times(std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::now()
                    - std::time::Duration::from_secs(GC_STALE_SESSION_AGE_SECS),
            ))
            .expect("backdates the expired session");
        let pool = shadow.join("file-history");
        std::fs::create_dir_all(&pool).expect("pool dir");
        let doomed = pool.join("f".repeat(64));
        std::fs::write(&doomed, vec![0u8; 64]).expect("blob stub");
        let blob_file = std::fs::File::open(&doomed).expect("opens the blob");
        blob_file
            .set_times(std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::now()
                    - std::time::Duration::from_secs(GC_STALE_BLOB_AGE_SECS),
            ))
            .expect("backdates the blob");
        let dry = crate::run_gc_pass(&store, None, false);
        assert_eq!(dry.sessions.deleted, vec![expired.clone()]);
        assert_eq!(
            dry.blobs.deleted,
            vec!["f".repeat(64)],
            "the doomed session's blob is reported, not spared: {dry:?}"
        );
        assert!(doomed.exists(), "the dry run deletes nothing");
        let wet = crate::run_gc_pass(&store, None, true);
        assert_eq!(dry.blobs.deleted, wet.blobs.deleted, "identical counts");
        assert!(!doomed.exists(), "the wet run removes it");
    }

    #[test]
    fn test_reconstruct_rebuilds_compacted_context_from_summary() {
        // Contract 027 revision, the resume cure: a `compaction` event with a
        // summary body rebuilds the compacted base — the boundary drops the
        // pre-boundary history and re-derives the summary message, so a
        // resumed session continues from the folded context instead of
        // replaying every pre-compaction event.
        let lead = shadow_core::compaction::SUMMARY_LEAD_SENTENCE;
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "pre-compaction history".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "compact-1",
                EventKind::Compaction {
                    reason: "manual".to_owned(),
                    strategy: "full".to_owned(),
                    tokens_before: 100,
                    tokens_after: 20,
                    summary: Some("the folded summary body".to_owned()),
                    mode: None,
                    pivot_seq: None,
                    cleared: None,
                },
            ),
            event(
                3,
                "turn-2",
                EventKind::UserPrompt {
                    text: "post-compaction prompt".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        assert_eq!(
            messages.len(),
            2,
            "summary message + post-boundary prompt only"
        );
        assert_eq!(messages[0].role, "user");
        assert_eq!(
            messages[0].content.as_deref(),
            Some(
                format!("[compacted session summary]\n{lead}\n\nthe folded summary body").as_str()
            ),
            "the summary message shape matches the live rebuild"
        );
        assert_eq!(
            messages[1].content.as_deref(),
            Some("post-compaction prompt"),
            "post-boundary events replay on the new base"
        );
        assert!(
            !messages.iter().any(|m| m
                .content
                .as_deref()
                .is_some_and(|c| c.contains("pre-compaction"))),
            "no pre-boundary history may survive"
        );
    }

    #[test]
    fn test_reconstruct_replays_todo_reminder_event() {
        // The task-list reminder replays verbatim on resume (contract 174):
        // the event carries the exact body the live loop pushed, so the
        // resumed prefix keeps the bytes the provider already saw — the
        // same face the lazy channel's replay covers (contract 172).
        let body = format!(
            "{open}todo:\n\nlist\n{close}",
            open = shadow_instructions::REMINDER_OPEN,
            close = shadow_instructions::REMINDER_CLOSE
        );
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::TodoReminderInjected {
                    content: body.clone(),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        assert_eq!(messages.len(), 2, "prompt + replayed reminder");
        assert_eq!(messages[1].role, "user", "the reminder rides user role");
        assert_eq!(
            messages[1].content.as_deref(),
            Some(body.as_str()),
            "byte-for-byte replay of the reminder body"
        );
    }

    #[test]
    fn test_reconstruct_defers_change_notice_inside_tool_run() {
        // Contract 225 + 064: a change notice RECORDED mid-tool-run (the
        // event stream's emission order) must not replay as a user message
        // between the assistant's tool_calls and their results — that split
        // adjacency shipped an unpaired history to the provider as an
        // upstream 400 (2026-10-04). The notice defers and surfaces after
        // the run's last tool message: the live assembly shape.
        let body = format!(
            "{open}target.txt was modified, either by the user or by a linter.{close}",
            open = shadow_instructions::REMINDER_OPEN,
            close = shadow_instructions::REMINDER_CLOSE
        );
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "call_1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "echo" }),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::FileChangeNotice {
                    path: "target.txt".to_owned(),
                    content: body.clone(),
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    call_id: "call_1".to_owned(),
                    ok: true,
                    tool_name: Some("bash".to_owned()),
                    budget_kind: Some("inline".to_owned()),
                    reference: shadow_protocol::ToolResultRef::Inline("out".to_owned()),
                    duration_ms: None,
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        assert!(
            super::well_formed_tool_pairs(&messages),
            "the notice must not split the tool-run adjacency: {}",
            super::unpaired_tool_calls(&messages)
        );
        assert_eq!(
            messages.len(),
            4,
            "prompt + assistant + tool + the deferred notice"
        );
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[2].role, "tool");
        assert_eq!(
            messages[3].role, "user",
            "the notice surfaces after the run's last tool message"
        );
        assert_eq!(
            messages[3].content.as_deref(),
            Some(body.as_str()),
            "byte-for-byte replay of the deferred notice body"
        );
    }

    // REQ-SHADOW-041: a persisted hook_rewake completion replays as the
    // same tail user message face — after the run's last tool message, not
    // splitting the tool-run adjacency.
    #[test]
    fn test_hook_rewake_resume_replays_tail_user_message() {
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "call_1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "echo" }),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    call_id: "call_1".to_owned(),
                    ok: true,
                    tool_name: Some("bash".to_owned()),
                    budget_kind: Some("inline".to_owned()),
                    reference: shadow_protocol::ToolResultRef::Inline("out".to_owned()),
                    duration_ms: None,
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::HookRewake {
                    hook: "hooks.user_prompt_submit".to_owned(),
                    event: "user_prompt_submit".to_owned(),
                    outcome: "ok".to_owned(),
                    blocking: true,
                    output: Some("background detail".to_owned()),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        assert!(
            super::well_formed_tool_pairs(&messages),
            "the completion record must not split the tool-run adjacency: {}",
            super::unpaired_tool_calls(&messages)
        );
        let tail = messages.last().expect("the replay lands a tail message");
        assert_eq!(
            tail.role, "user",
            "the completion replays as a user message"
        );
        let body = tail.content.as_deref().unwrap_or_default();
        assert!(
            body.contains("Background hook `hooks.user_prompt_submit`")
                && body.contains("woke the agent")
                && body.contains("background detail"),
            "the body is the shared formatter's reminder envelope: {body}"
        );
    }

    // REQ-SHADOW-041 review fix: a DELIVERED reminder body already owns its
    // `UserPrompt` record (the idle submission face and the 224 mid-turn
    // injection face each persist one), so the replay face must not add a
    // second copy — the resumed prefix carries the body exactly ONCE,
    // whichever order the two events landed in. An event-only completion
    // (no prompt record — the run-mode harvest shape above) still replays.
    #[test]
    fn test_hook_rewake_resume_dedupes_delivered_body() {
        let body = super::hook_rewake_reminder_body(
            "hooks.stop",
            "stop",
            "ok",
            true,
            Some("background detail"),
        );
        let build = |rewake_first: bool| {
            let rewake = event(
                1,
                "turn-1",
                EventKind::HookRewake {
                    hook: "hooks.stop".to_owned(),
                    event: "stop".to_owned(),
                    outcome: "ok".to_owned(),
                    blocking: true,
                    output: Some("background detail".to_owned()),
                },
            );
            let prompt = event(
                2,
                "turn-1",
                EventKind::UserPrompt {
                    text: body.clone(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            );
            if rewake_first {
                vec![rewake, prompt]
            } else {
                vec![prompt, rewake]
            }
        };
        for (order, events) in [
            ("rewake first", build(true)),
            ("prompt first", build(false)),
        ] {
            let messages = reconstruct_messages(&events);
            let copies = messages
                .iter()
                .filter(|message| {
                    message.role == "user" && message.content.as_deref() == Some(body.as_str())
                })
                .count();
            assert_eq!(copies, 1, "{order}: the body replays exactly once");
        }
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "the end-to-end order test drives the whole production consume tail with real fixtures in one linear script; splitting it would scatter the ordering under test"
    )]
    async fn test_run_recall_event_persisted_in_conversation_order() {
        // Contract 160 revision (review fix) + second revision: the file
        // order (prompt → turn events → recall) is asserted by driving the
        // PRODUCTION consume machinery end to end — a real recaller, a real
        // prefetch whose selector settles (the scripted reply names the
        // seeded stem), the real collect + inject_memory_recall, and the
        // real session store appends run()'s tail makes. The old test
        // hand-built the event list and asserted against itself (the
        // vacuous shape is retired).
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                // Slot 0: the recall SELECTOR's reply (the test waits
                // for the selector to settle before the turn, so the
                // scripts hold deterministically).
                vec![shadow_provider::ProviderChunk::Text {
                    text: "user-role".to_owned(),
                }],
                // Slot 1: the main turn's answer.
                vec![shadow_provider::ProviderChunk::Text {
                    text: "the user is a data scientist".to_owned(),
                }],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(Arc::clone(&provider), Arc::clone(&registry), context);
        let (mem_dir, _mem_guard) = temp_dir();
        let memory_store = shadow_memory::MemoryStore::open(&mem_dir).expect("store opens");
        memory_store
            .append(&shadow_memory::MemoryEntry {
                name: "user-role".to_owned(),
                description: "who the user is".to_owned(),
                kind: shadow_memory::MemoryType::User,
                body: "data scientist, focused on observability".to_owned(),
            })
            .expect("append seeds the topic");
        let recaller = std::sync::Arc::new(shadow_core::memory::MemoryRecaller::new(
            memory_store,
            shadow_config::MemorySettings {
                auto_extract: false,
                extract_every_n_turns: 1,
                ..shadow_config::MemorySettings::default()
            },
            Arc::clone(&provider),
            &agent,
            Arc::clone(&registry),
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        ));
        let (session_dir, _session_guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(session_dir);
        let sid = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("session creates");
        // run()'s tail, in run()'s order (contract 160, 2026-11-03
        // revision): the selector starts BEFORE the prompt is submitted, the
        // TURN LOOP injects its payload at a request head, and the CLI does
        // no injection of its own any more.
        let prompt = "what is the user role";
        assert!(
            recaller.start_recall_prefetch(&agent, prompt),
            "multi-word prompt spawns the selector"
        );
        let prompt_event = agent.submit_prompt(prompt).expect("submit succeeds");
        store.append(&sid, &prompt_event).expect("prompt persists");
        // The port rides the loop's context (the same install the real
        // assembly performs) — that is what makes the turn loop pump.
        let recall_port: Arc<dyn shadow_core::memory::RecallSource> =
            std::sync::Arc::clone(&recaller) as _;
        assert!(
            agent.set_recall_source(recall_port),
            "the recall port attaches once"
        );
        // Wait for the selector to settle so response slot 0 stays the
        // selector's; the turn itself never waits (the take is a try-take).
        let settle_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !recaller.recall_settled() {
            assert!(
                std::time::Instant::now() < settle_deadline,
                "the selector settles in time"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let events = agent.run_turn().await.expect("turn runs");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "the turn produces the assistant reply"
        );
        recaller.observe(&agent, &events).await;
        recaller.finish_recall_prefetch();
        // The injection happened INSIDE the turn: the event is already in
        // this turn's stream, not appended by the CLI afterwards.
        let injected = events
            .iter()
            .find_map(|e| match &e.kind {
                shadow_protocol::EventKind::MemoryRecallInjected { topics, content } => {
                    Some((topics.clone(), content.clone()))
                }
                _ => None,
            })
            .expect("the turn loop injected the settled recall");
        assert_eq!(injected.0, vec!["user-role".to_owned()]);
        let recall_body = injected.1;
        store
            .append_batch(&sid, &events)
            .expect("the turn batch persists");
        // REAL file assertions: kind order and a byte-for-byte replay.
        let loaded = store.resume(&sid).expect("session resumes");
        let prompt_index = loaded
            .events
            .iter()
            .position(|e| matches!(e.kind, shadow_protocol::EventKind::UserPrompt { .. }))
            .expect("prompt event");
        let assistant_index = loaded
            .events
            .iter()
            .position(|e| {
                // The persistence projection consolidates delta runs into
                // whole-block events (contract 155) — the file carries
                // AssistantText, the live stream TextDelta.
                matches!(
                    e.kind,
                    shadow_protocol::EventKind::AssistantText { .. }
                        | shadow_protocol::EventKind::TextDelta { .. }
                )
            })
            .expect("assistant event");
        let recall_index = loaded
            .events
            .iter()
            .position(|e| {
                matches!(
                    e.kind,
                    shadow_protocol::EventKind::MemoryRecallInjected { .. }
                )
            })
            .expect("recall event");
        // Contract 160 (2026-11-03 revision): the payload is injected at the
        // request head, so it sits BETWEEN the prompt and the reply that
        // request produced — not after the whole turn.
        assert!(
            prompt_index < recall_index && recall_index < assistant_index,
            "file order = conversation order: prompt → recall → reply"
        );
        for (expected, event) in (1u64..).zip(&loaded.events) {
            assert_eq!(
                event.seq, expected,
                "the persisted seqs are contiguous from 1"
            );
        }
        let messages = super::reconstruct_messages(&loaded.events);
        let contents: Vec<&str> = messages
            .iter()
            .filter_map(|m| m.content.as_deref())
            .collect();
        // The needle must be UNIQUE to the assistant turn: the seeded topic
        // body also says "data scientist", so a short needle would match the
        // recall message and make the ordering assertion compare an index
        // with itself.
        let assistant_position = contents
            .iter()
            .position(|c| c.contains("the user is a data scientist"))
            .expect("assistant replays");
        let recall_position = contents
            .iter()
            .position(|c| c.contains("recalled memory"))
            .expect("recall replays");
        assert!(
            recall_position < assistant_position,
            "resume replays the recall body before the reply it preceded"
        );
        assert_eq!(
            contents[recall_position], recall_body,
            "byte-for-byte replay of the recall body"
        );
    }

    /// Restores a process env var on drop (panic-safe test env hygiene).
    struct EnvVarGuard(String);

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            // SAFETY: tests are single-threaded here; the guarded variable is
            // restored on drop (panic-safe test env hygiene). Edition-2024
            // marks process-env mutation unsafe.
            unsafe {
                std::env::remove_var(&self.0);
            }
        }
    }

    #[test]
    fn test_permission_mode_never_blocks_would_ask() {
        // `[permissions] mode = "never"` intercepts would-ask commands as
        // denials, equivalent to `--no-approve` (contract 035).
        let model = crate::permission_model(
            false,
            "never",
            shadow_execpolicy::rules::RuleFile::default(),
        );
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_permission_mode_allow_passes() {
        let model = crate::permission_model(
            false,
            "allow",
            shadow_execpolicy::rules::RuleFile::default(),
        );
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_permission_mode_default_ask() {
        // No permissions config keeps the default ask behavior.
        let model =
            crate::permission_model(false, "ask", shadow_execpolicy::rules::RuleFile::default());
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Ask
        );
    }

    #[test]
    fn test_rules_file_deny_enforced() {
        // A `shadow.rules` `deny` prefix is loaded and enforced at model
        // assembly (contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.rules"), "deny = [\"rm\"]\n").expect("writes rules");
        let rules = crate::load_rules_gated(&dir, None, true)
            .expect("rules load")
            .0;
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("rm -rf /").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_rules_file_allow_overrides_heuristic() {
        // An explicit `allow` prefix wins over the heuristic (contract 042).
        // 批2修订: TRUSTED project layer — the allow rides verbatim.
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.rules"),
            "allow = [\"npm install lodash\"]\n",
        )
        .expect("writes rules");
        let rules = crate::load_rules_gated(&dir, None, true)
            .expect("rules load")
            .0;
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_untrusted_project_allow_rules_stripped() {
        // Contract 042 批2修订 (third-party review N2, user decision):
        // an UNTRUSTED project layer loads tightening rules only — the
        // `allow` entries strip with a violation record; deny/network ride.
        // An hostile repository cannot self-authorize `rm` by shipping a
        // shadow.rules.
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.rules"),
            "allow = [\"rm\"]\ndeny = [\"curl\"]\n",
        )
        .expect("writes rules");
        let (rules, stripped) = crate::load_rules_gated(&dir, None, false).expect("rules load");
        assert_eq!(
            stripped,
            vec![("shadow.rules".to_owned(), "rm".to_owned())],
            "the allow entry strips with its source file recorded"
        );
        assert!(rules.allow.is_empty(), "no allow survives the gate");
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("rm -rf /tmp/x").decision,
            shadow_execpolicy::Decision::Ask,
            "the self-authorized allow does not ride"
        );
        assert_eq!(
            model.evaluate("curl http://ok.example.com").decision,
            shadow_execpolicy::Decision::Deny,
            "the tightening deny rule keeps deciding"
        );
    }

    #[test]
    fn test_malformed_rules_file_is_error() {
        // A present-but-malformed rules file is surfaced, never silently
        // ignored (deny rules must not be dropped, contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.rules"), "deny = [\n").expect("writes corrupt rules");
        crate::load_rules_gated(&dir, None, true).unwrap_err();
    }

    #[test]
    fn test_rules_files_config_key_wired() {
        // `permissions.rules_files` names the loaded rule files (contract
        // 139): a configured file's deny entries reach the merged policy.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("custom.rules"), "deny = [\"rm\"]\n").expect("writes rules");
        std::fs::write(
            dir.join("shadow.toml"),
            "[permissions]\nrules_files = [\"custom.rules\"]\n",
        )
        .expect("writes shadow.toml");
        let config = loader(&dir);
        let rules = crate::load_rules_gated(&dir, Some(&config), true)
            .expect("rules load")
            .0;
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("rm -rf /").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_rules_files_default_unchanged() {
        // Without the key the single `shadow.rules` loads exactly as before
        // (contract 139: the default behavior is unchanged).
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.rules"), "deny = [\"git push\"]\n").expect("writes rules");
        let rules = crate::load_rules_gated(&dir, None, true)
            .expect("rules load")
            .0;
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("git push --force").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_resolve_effort_rejects_non_string() {
        // A present-but-non-string `effort.default` is the same class of
        // configuration error as a mistyped tier: startup fails loudly
        // (contract 139), it never silently degrades.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[effort]\ndefault = 3\n")
            .expect("writes shadow.toml");
        let config = loader(&dir);
        let error = resolve_effort(Some(&config)).expect_err("non-string tier fails");
        assert!(error.contains("effort"), "error names the key: {error}");
    }

    #[test]
    fn test_fixture_still_validates_effort() {
        // Effort validation precedes the fixture short-circuit (contract
        // 139): the same invalid config fails identically with or without
        // `--fixture`.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[effort]\ndefault = \"ultra\"\n")
            .expect("writes shadow.toml");
        let config = loader(&dir);
        let error = build_provider_for_profile(
            Some("unused-fixture.json"),
            Some(&config),
            None,
            StartupProfile::Full,
        )
        .expect_err("invalid effort fails even with a fixture");
        assert!(error.contains("effort"), "error names the key: {error}");
    }

    #[test]
    fn test_reasoning_delta_round_trips_to_reconstructed_message() {
        // Persisted reasoning deltas rebuild the assistant tool-call
        // message's replay field (contract 137): resume reproduces what the
        // live loop attached.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "think ".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "more".to_owned(),
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "call-1".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": "a" }),
                },
            ),
            event(
                5,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "call-1".to_owned(),
                    ok: true,
                    tool_name: Some("read".to_owned()),
                    budget_kind: None,
                    reference: ToolResultRef::Inline("ok".to_owned()),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        let assistant = messages
            .iter()
            .find(|m| m.tool_calls.is_some())
            .expect("assistant tool-call message exists");
        assert_eq!(
            assistant.reasoning_content.as_deref(),
            Some("think more"),
            "the replay field is rebuilt from persisted deltas"
        );
    }

    #[test]
    fn test_reconstruct_maps_bash_exec_to_user_text() {
        // A `!` direct exec replays as a user-role text message (contract
        // 141): Ran header, fenced output, exit footnote — so the resumed
        // session's next turn sees what the operator ran.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::BashExec {
                    command: "echo hello".to_owned(),
                    output: "hello\n".to_owned(),
                    exit_code: Some(0),
                    excluded: false,
                    timed_out: false,
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        let replay = messages
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| m.content.as_deref().unwrap_or_default())
            .find(|text| text.contains("Ran `echo hello`"))
            .expect("the bash exec replays as a user message");
        assert!(
            replay.contains("```\nhello"),
            "the output is fenced inside the replay: {replay}"
        );
        assert!(replay.ends_with("(exit code 0)"), "exit footnote: {replay}");
    }

    #[test]
    fn test_reconstruct_skips_excluded_bash_exec() {
        // The `!!` variant never enters the reconstruction product (contract
        // 141 excluded-output invariant): it stays an operator-only record.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::BashExec {
                    command: "echo quiet".to_owned(),
                    output: "quiet\n".to_owned(),
                    exit_code: Some(0),
                    excluded: true,
                    timed_out: false,
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        assert!(
            !messages.iter().any(|m| m
                .content
                .as_deref()
                .is_some_and(|text| text.contains("echo quiet") || text.contains("quiet"))),
            "the excluded run's text is absent from every message"
        );
    }

    #[test]
    fn test_reconstructed_plain_round_omits_reasoning() {
        // A plain-text segment never carries the replay field after
        // reconstruction (contract 137 mirrors the live attachment rule).
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "quiet".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "plain".to_owned(),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        let assistant = messages
            .iter()
            .find(|m| m.role == "assistant")
            .expect("assistant message exists");
        assert!(assistant.tool_calls.is_none(), "plain round: no tool calls");
        assert!(
            assistant.reasoning_content.is_none(),
            "plain rounds never carry the replay field: {:?}",
            assistant.reasoning_content
        );
    }

    #[test]
    fn test_ask_decision_upgradable_via_approve() {
        // The approval path is functional in production: a would-ask command is
        // upgraded to allow through the session allowlist (contract 042).
        let gate = Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        ));
        assert_eq!(
            gate.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Ask
        );
        gate.approve("npm install");
        assert_eq!(
            gate.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_untrusted_project_instructions_stripped() {
        // An untrusted project's `[project] instructions` never reach the
        // agent (trust gate active, contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"run this\"]\n",
        )
        .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads merged config");
        assert!(!config.project_trusted());
        assert!(config.project_instructions().is_empty());
    }

    #[test]
    fn test_unreachable_hook_event_rejected() {
        // Contract 184 F2 (229 evolution): the producer-less rejection is
        // VACUOUS — every vocabulary event has a producer (`session_end` is
        // host-produced beside `config_change` since 229), so the formerly
        // rejected name resolves and the unreachable set derives empty. The
        // classified-error face stays wired to the single source for any
        // future producer-less addition; nothing hand-maintained remains.
        assert!(shadow_config::hooks_unreachable_events().is_empty());
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[hooks.session_end]\ncommand = \"echo x\"\n").expect("parses"),
            )
            .load()
            .expect("loads");
        let hooks = shadow_config::hooks_from_config(Some(&config))
            .expect("session_end resolves — it has a producer now");
        assert_eq!(hooks.len(), 1);
    }

    // REQ-SHADOW-041: the config third state reaches the registry —
    // `mode = "asyncrewake"` assembles a HookMode::AsyncRewake spec (the
    // same bridge the sync/async mapping uses, so the reload face cannot
    // drift from the boot-built shape).
    #[test]
    fn test_asyncrewake_mode_assembly_mapping() {
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[hooks.stop]\ncommand = \"echo x\"\nmode = \"asyncrewake\"\n")
                    .expect("parses"),
            )
            .load()
            .expect("loads");
        let entries = shadow_config::hooks_from_config(Some(&config)).expect("resolves");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].mode, shadow_config::HookEntryMode::AsyncRewake);
        let spec = super::hook_from_entry(&entries[0]);
        assert_eq!(
            spec.mode,
            shadow_hooks::HookMode::AsyncRewake,
            "the third state assembles to the runtime rewake mode"
        );
    }

    #[test]
    fn test_config_hook_name_becomes_the_operator_label() {
        // End to end: `[hooks.<event>] name = "..."` must reach the spec's
        // LABEL, because the label is what every operator face renders
        // (through `hook_attribution`). A parsed-but-unused name would leave
        // the ambiguity in place while looking configured.
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[hooks.post_tool_use]\ncommand = \"echo x\"\nname = \"lint\"\n")
                    .expect("parses"),
            )
            .load()
            .expect("loads");
        let entries = shadow_config::hooks_from_config(Some(&config)).expect("resolves");
        assert_eq!(entries.len(), 1);
        let spec = super::hook_from_entry(&entries[0]);
        assert_eq!(spec.label, "lint", "the operator's name IS the label");
        assert_eq!(
            shadow_protocol::hook_attribution(&spec.label),
            "lint",
            "the projection renders it as written"
        );

        // Unnamed: the config path stays the label, unchanged from before the
        // key existed (audit assertions and replayed sessions rely on it).
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[hooks.post_tool_use]\ncommand = \"echo x\"\n").expect("parses"),
            )
            .load()
            .expect("loads");
        let entries = shadow_config::hooks_from_config(Some(&config)).expect("resolves");
        let spec = super::hook_from_entry(&entries[0]);
        assert_eq!(spec.label, "hooks.post_tool_use");
        assert_eq!(
            shadow_protocol::hook_attribution(&spec.label),
            "config",
            "an unnamed hook still renders as the config layer"
        );
    }

    #[test]
    fn test_reachable_hook_events_still_accepted() {
        // Contract 184 F2 (230 evolution, 232 revision): the WHOLE
        // vocabulary resolves — twenty-one reachable events plus the two
        // externally produced ones (the rejection set is empty).
        let reachable: Vec<&str> = shadow_hooks::HookEvent::all()
            .into_iter()
            .map(shadow_hooks::HookEvent::as_str)
            .collect();
        assert_eq!(reachable.len(), 23);
        for event in reachable {
            let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
                .with_global(
                    toml::from_str(&format!("[hooks.{event}]\ncommand = \"echo x\"\n"))
                        .expect("parses"),
                )
                .load()
                .expect("loads");
            let hooks = shadow_config::hooks_from_config(Some(&config))
                .unwrap_or_else(|e| panic!("{event} rejected: {e}"));
            assert_eq!(hooks.len(), 1);
        }
    }

    #[test]
    fn test_config_error_precedes_provider_error() {
        // Contract 184 F5: the run-entry pre-check rejects a misconfigured
        // hook section BEFORE any provider construction — the surfaced
        // error is the config diagnostic, never "no API key configured".
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[hooks.wrong_event]\ncommand = \"echo x\"\n").expect("parses"),
            )
            .load()
            .expect("loads");
        // The exact predicate the run entry uses; a provider would never be
        // reached once this rejects.
        let precheck = shadow_config::hooks_from_config(Some(&config));
        assert!(precheck.is_err(), "the pre-check rejects the section");
        assert!(
            precheck.expect_err("named").contains("wrong_event"),
            "the error names the config problem"
        );
    }

    #[test]
    fn test_array_shape_check_precedes_unreachable_check() {
        // Contract 184 F8 revision: `[[hooks.<unreachable-event>]]` reports
        // the ARRAY guidance (the operator's actual mistake) rather than the
        // reachability guidance, which would steer them onto other events
        // with the same broken shape.
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[[hooks.session_end]]\ncommand = \"echo x\"\n").expect("parses"),
            )
            .load()
            .expect("loads");
        let err = shadow_config::hooks_from_config(Some(&config)).expect_err("rejected");
        assert!(
            err.contains("array-of-tables syntax"),
            "the array guidance wins: {err}"
        );
        assert!(
            !err.contains("no producer"),
            "the reachability guidance must not shadow the shape problem: {err}"
        );
    }

    #[test]
    fn test_broken_project_toml_is_a_hard_loader_error() {
        // Contract 184 F5 revision: a broken project-layer TOML is a HARD
        // loader error — the exact class the shared precheck propagates so
        // the operator sees the parse failure naming their file, never the
        // provider's "no API key configured" mask.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "not valid toml =====").expect("writes");
        let broken = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .load();
        assert!(broken.is_err(), "a broken project layer is a hard error");
    }

    #[test]
    fn test_unreachable_event_error_lists_single_source_vocabulary() {
        // Contract 184 F2 revision: the classified error's reachable list is
        // DERIVED from `shadow_hooks::reachable_events` — the twelve names
        // quoted match the single source exactly, so the message can never
        // disagree with the rejection behavior. (229 evolution: the
        // rejection face is vacuous — the reachable+external single sources
        // cover the whole vocabulary, so this pins the three sets stay in
        // lockstep instead of asserting an error that can no longer fire.)
        let expected: Vec<&str> = shadow_hooks::reachable_events()
            .into_iter()
            .map(shadow_hooks::HookEvent::as_str)
            .collect();
        let external: Vec<&str> = shadow_hooks::externally_produced_events()
            .into_iter()
            .map(shadow_hooks::HookEvent::as_str)
            .collect();
        let all: Vec<&str> = shadow_hooks::HookEvent::all()
            .into_iter()
            .map(shadow_hooks::HookEvent::as_str)
            .collect();
        assert_eq!(expected.len() + external.len(), all.len());
        for name in &all {
            assert!(
                expected.contains(name) || external.contains(name),
                "{name} sits in exactly one producer set"
            );
        }
    }

    #[test]
    fn test_array_syntax_error_names_single_section_rule() {
        // Contract 184 F8: the [[hooks.<event>]] spelling states the
        // one-section rule instead of a bare type complaint.
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(
                toml::from_str("[[hooks.pre_tool_use]]\ncommand = \"echo x\"\n").expect("parses"),
            )
            .load()
            .expect("loads");
        let err = shadow_config::hooks_from_config(Some(&config)).expect_err("array rejected");
        assert!(
            err.contains("one hooks.<event> section"),
            "the error states the rule: {err}"
        );
    }

    #[test]
    fn test_trusted_project_instructions_visible() {
        // Once the CLI wires `with_project_trust(true)`, the project's
        // instruction lines are exposed for the system prompt (contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"run this\"]\n",
        )
        .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads merged config");
        assert!(config.project_trusted());
        assert_eq!(config.project_instructions(), vec!["run this"]);
    }

    #[test]
    fn test_project_trusted_from_env_parses() {
        // The CLI trust decision reads the operator-controlled env var and
        // defaults to untrusted (contract 042).
        assert!(crate::project_trusted_from_env(&BTreeMap::from([(
            "SHADOW_TRUST_PROJECT".to_owned(),
            "true".to_owned(),
        )])));
        assert!(!crate::project_trusted_from_env(&BTreeMap::from([(
            "SHADOW_TRUST_PROJECT".to_owned(),
            "0".to_owned(),
        )])));
        assert!(!crate::project_trusted_from_env(&BTreeMap::new()));
    }

    #[test]
    fn test_provider_identity_config_wires_all_adapters() {
        // REQ-SHADOW-050: the identity pair lives at the TOP-LEVEL
        // `[provider]` table, so ONE configuration must reach whichever
        // adapter `provider.default` activates — a per-vendor copy would
        // let a provider switch silently drop the client identity.
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[provider]\nuser_agent = \"shadow/0.10.0\"\nsession_header = \"x-opencode-session\"\n",
        )
        .expect("writes toml");
        let config = loader(&dir);
        let deepseek =
            super::deepseek_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                .expect("config builds");
        assert_eq!(deepseek.user_agent.as_deref(), Some("shadow/0.10.0"));
        assert_eq!(
            deepseek.session_header.as_deref(),
            Some("x-opencode-session")
        );
        let openai =
            super::openai_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                .expect("config builds");
        assert_eq!(openai.user_agent.as_deref(), Some("shadow/0.10.0"));
        assert_eq!(openai.session_header.as_deref(), Some("x-opencode-session"));
        let anthropic =
            super::anthropic_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                .expect("config builds");
        assert_eq!(anthropic.user_agent.as_deref(), Some("shadow/0.10.0"));
        assert_eq!(
            anthropic.session_header.as_deref(),
            Some("x-opencode-session")
        );
        // Unconfigured: every adapter keeps the pre-requirement wire shape.
        for (label, user_agent, session_header) in [
            (
                "deepseek",
                super::deepseek_config(None, None, shadow_protocol::StartupProfile::Full)
                    .expect("config builds")
                    .user_agent,
                super::deepseek_config(None, None, shadow_protocol::StartupProfile::Full)
                    .expect("config builds")
                    .session_header,
            ),
            (
                "openai",
                super::openai_config(None, None, shadow_protocol::StartupProfile::Full)
                    .expect("config builds")
                    .user_agent,
                super::openai_config(None, None, shadow_protocol::StartupProfile::Full)
                    .expect("config builds")
                    .session_header,
            ),
            (
                "anthropic",
                super::anthropic_config(None, None, shadow_protocol::StartupProfile::Full)
                    .expect("config builds")
                    .user_agent,
                super::anthropic_config(None, None, shadow_protocol::StartupProfile::Full)
                    .expect("config builds")
                    .session_header,
            ),
        ] {
            assert!(user_agent.is_none(), "{label}: no default User-Agent");
            assert!(
                session_header.is_none(),
                "{label}: no default session header"
            );
        }
    }

    #[test]
    fn test_provider_identity_config_errors_fail_startup() {
        // A malformed identity fails assembly instead of sending nothing:
        // a silently-dropped header would look configured and never arrive.
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[provider]\nsession_header = \"not a header name\"\n",
        )
        .expect("writes toml");
        let config = loader(&dir);
        for (label, error) in [
            (
                "deepseek",
                super::deepseek_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                    .expect_err("invalid header rejected"),
            ),
            (
                "openai",
                super::openai_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                    .expect_err("invalid header rejected"),
            ),
            (
                "anthropic",
                super::anthropic_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                    .expect_err("invalid header rejected"),
            ),
        ] {
            assert!(
                error.contains("provider.session_header"),
                "{label}: the startup error names the key: {error}"
            );
        }
    }

    #[test]
    fn test_provider_base_url_config_overrides_default_28() {
        test_provider_base_url_config_overrides_default();
    }

    #[test]
    fn test_provider_base_url_config_overrides_default_21() {
        test_provider_base_url_config_overrides_default();
    }

    #[test]
    fn test_provider_base_url_config_overrides_default() {
        // Absent the key, every adapter keeps its official endpoint; present,
        // `provider.<name>.base_url` overrides it in all three adapters
        // (contracts 004/021/028, 2026-08-23 user requirement).
        assert_eq!(
            super::deepseek_config(None, None, shadow_protocol::StartupProfile::Full)
                .expect("config builds")
                .base_url,
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            super::openai_config(None, None, shadow_protocol::StartupProfile::Full)
                .expect("config builds")
                .base_url,
            "https://api.openai.com/v1"
        );
        assert_eq!(
            super::anthropic_config(None, None, shadow_protocol::StartupProfile::Full)
                .expect("config builds")
                .base_url,
            "https://api.anthropic.com"
        );
        for name in ["deepseek", "openai", "anthropic"] {
            let (dir, _guard) = temp_dir();
            std::fs::write(
                dir.join("shadow.toml"),
                format!("[provider.{name}]\nbase_url = \"http://127.0.0.1:9/v1\"\n"),
            )
            .expect("writes toml");
            // The project layer's override is STRIPPED (security key, EP-1);
            // the same override via the trusted local layer is honored —
            // both faces asserted per provider.
            let stripped = loader(&dir);
            assert!(
                stripped
                    .get_str(&format!("provider.{name}.base_url"))
                    .is_none(),
                "{name}: the project layer cannot set the endpoint override"
            );
            let config = loader_trusted_local(
                &dir,
                &format!("[provider.{name}]\nbase_url = \"http://127.0.0.1:9/v1\"\n"),
            );
            let wired = match name {
                "deepseek" => {
                    super::deepseek_config(
                        Some(&config),
                        None,
                        shadow_protocol::StartupProfile::Full,
                    )
                    .expect("config builds")
                    .base_url
                }
                "openai" => {
                    super::openai_config(Some(&config), None, shadow_protocol::StartupProfile::Full)
                        .expect("config builds")
                        .base_url
                }
                _ => {
                    super::anthropic_config(
                        Some(&config),
                        None,
                        shadow_protocol::StartupProfile::Full,
                    )
                    .expect("config builds")
                    .base_url
                }
            };
            assert_eq!(
                wired, "http://127.0.0.1:9/v1",
                "{name} honors provider.<n>.base_url"
            );
        }
    }

    #[test]
    fn test_agent_turn_timeout_secs_wiring() {
        // `[agent] turn_timeout_secs` opts into the whole-turn wall clock
        // (shadow-143): absent keeps the loop unbounded, a positive value
        // enables it, and `0` is an explicit unbounded. With no config at
        // all the window default is the capability table's.
        let none = shadow_config::resolve_session_limits(
            shadow_provider::ProviderCapability::deepseek().context_window,
            None,
        )
        .expect("limits resolve");
        assert_eq!(none.turn_timeout, None);
        assert_eq!(none.context_window, 1_000_000);
        assert_eq!(none.max_output_tokens, None);
        for (raw, expected) in [
            (
                "[agent]\nturn_timeout_secs = 1\n",
                Some(Duration::from_secs(1)),
            ),
            ("[agent]\nturn_timeout_secs = 0\n", None),
        ] {
            let global = toml::from_str::<toml::Table>(raw).expect("parses global");
            let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
                .with_global(global)
                .load()
                .expect("config loads");
            let limits = shadow_config::resolve_session_limits(
                shadow_provider::ProviderCapability::deepseek().context_window,
                Some(&config),
            )
            .expect("limits resolve");
            assert_eq!(limits.turn_timeout, expected, "wiring for: {raw}");
        }
    }

    #[test]
    fn test_accept_images_override_wiring() {
        // Contract 181: `[provider.<active>] accept_images` overrides the
        // capability default in both directions — `false` disables image
        // input on a vision-claiming compatible endpoint, `true` enables it
        // on a text-only default. A non-boolean value fails startup.
        let disable_toml = toml::from_str::<toml::Table>(
            "[provider]\ndefault = \"openai\"\n[provider.openai]\naccept_images = false\n",
        )
        .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(disable_toml)
            .load()
            .expect("config loads");
        assert!(
            !crate::run::resolve_accepts_images(
                &shadow_provider::ProviderCapability::openai(),
                Some(&config),
            )
            .expect("override resolves"),
            "false disables image input on a vision-capable default"
        );
        let enable = toml::from_str::<toml::Table>("[provider.deepseek]\naccept_images = true\n")
            .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(enable)
            .load()
            .expect("config loads");
        assert!(
            crate::run::resolve_accepts_images(
                &shadow_provider::ProviderCapability::deepseek(),
                Some(&config),
            )
            .expect("override resolves"),
            "true enables image input on a text-only default"
        );
        let mistyped =
            toml::from_str::<toml::Table>("[provider.deepseek]\naccept_images = \"yes\"\n")
                .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(mistyped)
            .load()
            .expect("config loads");
        let error = crate::run::resolve_accepts_images(
            &shadow_provider::ProviderCapability::deepseek(),
            Some(&config),
        )
        .expect_err("non-boolean fails startup");
        assert!(
            error.contains("must be a boolean"),
            "classified diagnostic: {error}"
        );
    }

    #[test]
    fn test_config_context_window_overrides_compaction_budget() {
        // `[provider.deepseek] context_window = 500_000` overrides the
        // capability default and drives the auto-compaction budget
        // derivation (shadow-144).
        let global =
            toml::from_str::<toml::Table>("[provider.deepseek]\ncontext_window = 500_000\n")
                .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("config loads");
        let limits = shadow_config::resolve_session_limits(
            shadow_provider::ProviderCapability::deepseek().context_window,
            Some(&config),
        )
        .expect("limits resolve");
        assert_eq!(limits.context_window, 500_000);
        let budget = shadow_core::context::ContextBudget::new(
            limits.context_window,
            limits
                .max_output_tokens
                .unwrap_or(shadow_provider::ProviderCapability::deepseek().max_output_tokens),
        );
        assert_eq!(
            budget.autocompact_threshold,
            500_000
                - shadow_core::context::RESERVED_FOR_SUMMARY
                - shadow_core::context::AUTOCOMPACT_GUARD
        );
    }

    #[test]
    fn test_below_minimum_context_window_rejected() {
        // The dynamic floor (shadow-144 revision 2026-09-26): the
        // config-resolution face feeds the gate and the rejection names the
        // actual value and the required floor. The floor arithmetic itself
        // is pinned in shadow-core
        // (test_minimum_window_floor_rejects_degenerate_budget); the shared
        // funnel gate is pinned by
        // test_apply_session_limits_enforces_window_floor.
        let global =
            toml::from_str::<toml::Table>("[provider.deepseek]\ncontext_window = 10_000\n")
                .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("config loads");
        let limits = shadow_config::resolve_session_limits(
            shadow_provider::ProviderCapability::deepseek().context_window,
            Some(&config),
        )
        .expect("limits resolve");
        assert_eq!(limits.context_window, 10_000);
        let error = shadow_core::context::ContextBudget::ensure_supported_window(
            limits.context_window,
            limits.resolved_max_output_tokens(
                shadow_provider::ProviderCapability::deepseek().max_output_tokens,
            ),
        )
        .expect_err("the config-resolved degenerate window is rejected");
        assert_eq!(error.floor, 33_000);
        let message = error.to_string();
        assert!(
            message.contains("10000"),
            "actual value in message: {message}"
        );
        assert!(
            message.contains("33000"),
            "required floor in message: {message}"
        );
    }

    #[test]
    fn test_apply_session_limits_enforces_window_floor() {
        // The SINGLE assembly gate (shadow-144 revision 2026-09-26 review
        // fix F1): apply_session_limits — the funnel run / interactive /
        // serve / rpc all share — rejects a degenerate resolved pair and
        // passes a healthy one, so no CLI mode can skip the floor.
        let limits = shadow_config::SessionLimits {
            context_window: 10_000,
            max_output_tokens: None,
            turn_timeout: None,
            subagent_turn_timeout: None,
            accepts_images: false,
            stream_max_retries: shadow_config::DEFAULT_STREAM_MAX_RETRIES,
        };
        let (dir, _guard) = temp_dir();
        let wired = wired_agent(&dir);
        let error = apply_session_limits(wired, &limits)
            .expect_err("the funnel gate rejects the degenerate window");
        assert_eq!(error.floor, 33_000);
        let healthy = shadow_config::SessionLimits {
            context_window: 128_000,
            ..limits
        };
        let (dir, _guard) = temp_dir();
        let wired = wired_agent(&dir);
        let agent = apply_session_limits(wired, &healthy).expect("healthy limits apply");
        assert_eq!(agent.context_window(), 128_000);
    }

    #[test]
    fn test_apply_session_limits_transfers_stream_retry_budget() {
        // Contract 216: the resolved mid-stream retry budget rides the
        // assembly funnel — the loop's budget equals the limits field, so
        // the `provider.<active>.stream_max_retries` config key reaches
        // the turn driver instead of dying at resolution.
        let (dir, _guard) = temp_dir();
        let wired = wired_agent(&dir);
        let limits = shadow_config::SessionLimits {
            context_window: 128_000,
            max_output_tokens: None,
            turn_timeout: None,
            subagent_turn_timeout: None,
            accepts_images: false,
            stream_max_retries: 7,
        };
        let agent = apply_session_limits(wired, &limits).expect("limits apply");
        assert_eq!(agent.stream_retry_budget(), 7);
    }

    #[test]
    fn test_cli_max_output_tokens_override_reaches_session_limits() {
        // CLI-side seam of the output-cap chain (shadow-144): the override
        // resolves into `SessionLimits.max_output_tokens`, which
        // `apply_session_limits` feeds into every outgoing request; the
        // request-side flow is pinned in shadow-core and the DeepSeek wire
        // serialization by contract 045.
        let global =
            toml::from_str::<toml::Table>("[provider.deepseek]\nmax_output_tokens = 65536\n")
                .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("config loads");
        let limits = shadow_config::resolve_session_limits(
            shadow_provider::ProviderCapability::deepseek().context_window,
            Some(&config),
        )
        .expect("limits resolve");
        assert_eq!(limits.max_output_tokens, Some(65536));
    }

    #[test]
    fn test_invalid_model_limit_values_rejected_144() {
        test_invalid_model_limit_values_rejected();
    }

    #[test]
    fn test_invalid_model_limit_values_rejected() {
        // Zero / negative / non-integer limit values fail startup naming the
        // key — a mistyped limit never silently unsets (shadow-144).
        let cases = [
            (
                "[provider.deepseek]\ncontext_window = 0\n",
                "provider.deepseek.context_window",
            ),
            (
                "[provider.deepseek]\nmax_output_tokens = -5\n",
                "provider.deepseek.max_output_tokens",
            ),
            (
                "[provider.deepseek]\ncontext_window = \"abc\"\n",
                "provider.deepseek.context_window",
            ),
            (
                "[agent]\nturn_timeout_secs = \"abc\"\n",
                "agent.turn_timeout_secs",
            ),
            (
                "[agent]\nturn_timeout_secs = -1\n",
                "agent.turn_timeout_secs",
            ),
        ];
        for (raw, key) in cases {
            let global = toml::from_str::<toml::Table>(raw).expect("parses global");
            let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
                .with_global(global)
                .load()
                .expect("config loads");
            let error = shadow_config::resolve_session_limits(
                shadow_provider::ProviderCapability::deepseek().context_window,
                Some(&config),
            )
            .expect_err("invalid value rejects");
            assert!(error.contains(key), "{error} must name {key}");
        }
    }

    #[test]
    fn test_loop_and_compactor_share_resolved_window() {
        // The `/compact` round builds from the LIVE loop's resolved window:
        // one resolution, two consumers, no drift (shadow-144). The guard
        // MUST exercise the PRODUCTION assembly (wire_runtime_capabilities +
        // apply_session_limits) — a bare AgentLoop::new here would prove
        // nothing about the auto-compaction driver the loop actually runs
        // with (shadow-147).
        let limits = shadow_config::resolve_session_limits(
            shadow_provider::ProviderCapability::deepseek().context_window,
            None,
        )
        .expect("limits resolve");
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(
            shadow_core::agent::ScriptedProvider::new("deepseek-v4-flash", Vec::new()),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let (wired, _ctx) =
            shadow_core::subagent::wire_runtime_capabilities(provider, registry, &context);
        let agent = apply_session_limits(wired, &limits).expect("limits apply");
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        assert_eq!(
            compactor.context_window(),
            agent.context_window(),
            "manual-path consumer shares the resolved window"
        );
        assert_eq!(
            agent.compaction_window(),
            Some(agent.context_window()),
            "the INSTALLED auto-compaction driver shares the resolved window"
        );
    }

    #[test]
    fn test_config_override_reaches_auto_compact_threshold() {
        // shadow-147 end-to-end seam: `[provider.deepseek] context_window`
        // flows through the production assembly into the AUTO-compaction
        // driver's threshold — not just the manager budget.
        let global =
            toml::from_str::<toml::Table>("[provider.deepseek]\ncontext_window = 500_000\n")
                .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("config loads");
        let limits = shadow_config::resolve_session_limits(
            shadow_provider::ProviderCapability::deepseek().context_window,
            Some(&config),
        )
        .expect("limits resolve");
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(
            shadow_core::agent::ScriptedProvider::new("deepseek-v4-flash", Vec::new()),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let (wired, _ctx) =
            shadow_core::subagent::wire_runtime_capabilities(provider, registry, &context);
        let agent = apply_session_limits(wired, &limits).expect("limits apply");
        assert_eq!(agent.context_window(), 500_000);
        assert_eq!(agent.compaction_window(), Some(500_000));
        let budget = shadow_core::context::ContextBudget::new(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        assert_eq!(
            budget.autocompact_threshold,
            500_000
                - shadow_core::context::RESERVED_FOR_SUMMARY
                - shadow_core::context::AUTOCOMPACT_GUARD
        );
    }

    #[test]
    fn test_stripped_key_warning_names_key_and_remedy() {
        let violation = shadow_config::SecurityViolation {
            layer: shadow_config::Layer::Local,
            key: "provider.deepseek.api_key".to_owned(),
            path: Some(std::path::PathBuf::from(".shadow.local/shadow.toml")),
        };
        let message = super::stripped_key_warning(&violation);
        assert!(
            message.contains("provider.deepseek.api_key"),
            "names the key: {message}"
        );
        assert!(message.contains("shadow.toml"), "names the file: {message}");
        assert!(message.contains("untrusted"), "states the cause: {message}");
        assert!(
            message.contains("SHADOW_TRUST_PROJECT=1"),
            "names the remedy: {message}"
        );
    }

    #[test]
    fn test_stripped_key_warning_env_collision_names_rename_remedy() {
        // Review round 2 (C2): the CF-7 env mid-path collision rides the
        // violations face — its warning must NOT use the "untrusted
        // project" fallback (factually wrong: the env layer is always
        // trusted and the key may not be a security key at all). It names
        // the real cause and remedy.
        let violation = shadow_config::SecurityViolation {
            layer: shadow_config::Layer::Env,
            key: "effort.default".to_owned(),
            path: None,
        };
        let message = super::stripped_key_warning(&violation);
        assert!(
            message.contains("effort.default"),
            "names the key: {message}"
        );
        assert!(
            message.contains("collision"),
            "names the real cause: {message}"
        );
        assert!(
            message.contains("rename one variable"),
            "names the layer-correct remedy: {message}"
        );
        assert!(
            !message.contains("untrusted") && !message.contains("SHADOW_TRUST_PROJECT"),
            "no untrusted-project advice on the env face: {message}"
        );
    }

    #[test]
    fn test_stripped_key_warning_project_layer_names_git_remedy() {
        // The PROJECT layer is stripped unconditionally (contract 042): trust
        // never re-admits it, so the warning must not send the operator to
        // SHADOW_TRUST_PROJECT=1 — that remedy only re-admits the LOCAL
        // layer. The layer-correct remedy names .shadow.local / global.
        let violation = shadow_config::SecurityViolation {
            layer: shadow_config::Layer::Project,
            key: "permissions.mode".to_owned(),
            path: Some(std::path::PathBuf::from("shadow.toml")),
        };
        let message = super::stripped_key_warning(&violation);
        assert!(
            message.contains("permissions.mode"),
            "names the key: {message}"
        );
        assert!(
            message.contains(".shadow.local"),
            "names the layer-correct remedy: {message}"
        );
        assert!(
            !message.contains("SHADOW_TRUST_PROJECT"),
            "trust never re-admits the project layer: {message}"
        );
    }

    #[test]
    fn test_stripped_warnings_collected_for_trusted_project_mode_allow() {
        // The operator-report shape end to end: a TRUSTED project declaring
        // `[permissions] mode = "allow"` still has the key stripped (trust
        // gates the LOCAL layer only), the collection surface names it, and
        // the effective mode stays `ask` — the reason approval prompts kept
        // firing despite the operator's configuration.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[permissions]\nmode = \"allow\"\n")
            .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads merged config");
        assert!(config.project_trusted());
        assert_eq!(config.permission_mode(), "ask");
        let warnings = super::stripped_key_warnings(&config);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("permissions.mode") && w.contains(".shadow.local")),
            "the stripped auto-approve switch is named with its remedy: {warnings:?}"
        );
    }

    #[test]
    fn test_unset_api_key_env_errors_not_fallback() {
        // `api_key_env` names the exact variable: when it is unset, resolution
        // is a configuration error, never a silent fallback to the conventional
        // `<PROVIDER>_API_KEY` env var (contract 048).
        let (dir, _guard) = temp_dir();
        // api_key_env is a security key, so it must come from a trusted layer
        // (the project would be stripped); the global layer sets it here.
        let global = toml::from_str("[provider.deepseek]\napi_key_env = \"MY_CUSTOM_KEY\"\n")
            .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .with_project_dir(&dir)
            .load()
            .expect("loads merged config");
        let _env = EnvVarGuard("DEEPSEEK_API_KEY".to_owned());
        // SAFETY: single-threaded test; the guard restores the variable on drop.
        unsafe { std::env::set_var("DEEPSEEK_API_KEY", "sk-fallback") };
        let err = super::resolve_provider_key(Some(&config), "deepseek")
            .expect_err("unset api_key_env is a config error");
        assert!(
            err.contains("MY_CUSTOM_KEY"),
            "names the unset variable: {err}"
        );
        assert!(
            !err.contains("sk-fallback"),
            "never falls back to the env: {err}"
        );
    }

    #[tokio::test]
    async fn test_failed_turn_no_dangling_prompt_on_resume() {
        // A failed run persists its terminal error events, so the prompt it
        // already wrote has a matching terminal event and a resume does not
        // replay a dangling unanswered prompt (contract 048).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let provider = Arc::new(ScriptedProvider::failing("deepseek-v4-flash", "boom"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("hi").expect("injects");
        store
            .append(&id, &agent.user_prompt_event("hi", Vec::new()))
            .expect("prompt persisted");
        let err = agent
            .run_turn()
            .await
            .expect_err("provider 401 fails the turn");
        assert!(matches!(err, shadow_core::agent::LoopError::Provider(_)));
        // The terminal error events are persisted (the run() symmetry).
        store
            .append_batch(&id, agent.last_events())
            .expect("terminal events persisted");
        let loaded = store.resume(&id).expect("resumes");
        let has_prompt = loaded
            .events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::UserPrompt { .. }));
        let has_terminal = loaded
            .events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::Error { kind, .. } if kind == "provider"));
        assert!(has_prompt, "the prompt was recorded");
        assert!(
            has_terminal,
            "the failed turn left a terminal event, not a dangling prompt"
        );
        // The prompt is followed by a terminal event (no dangling tail): the
        // classified error event, then the TurnCompleted boundary that
        // closes every turn (shadow-162 review fix — the boundary is part of
        // the retained failure batch too).
        let last = loaded.events.last().expect("at least one event");
        assert!(
            matches!(&last.kind, EventKind::TurnCompleted { .. }),
            "the session ends with the turn boundary, not a dangling prompt"
        );
        assert!(
            loaded.events.iter().any(|e| matches!(
                &e.kind,
                EventKind::TurnCompleted {
                    failure: Some(_),
                    ..
                }
            )),
            "the boundary names the failure class"
        );
    }

    #[tokio::test]
    async fn test_mcp_wiring_degrades_in_production_assembly() {
        // Contract 161 at the CLI assembly face: one declared server whose
        // command does not exist degrades to a warning (captured via the
        // err_out channel's exit-code-free path — the registry keeps every
        // built-in, the assembly returns, no panic), while the absent-config
        // face performs zero wiring at all.
        let registry = builtin_registry();
        let before = registry.len();
        let config = mcp_config_with_dead_server();
        super::wire_mcp_into_registry(&registry, Some(&config)).await;
        assert_eq!(
            registry.len(),
            before,
            "the failed server registers nothing; the built-ins are intact"
        );
        // Absent config: the zero-surface face (no connections attempted).
        let registry = builtin_registry();
        super::wire_mcp_into_registry(&registry, None).await;
        assert_eq!(registry.len(), before, "no config, no wiring");
    }

    #[tokio::test]
    async fn test_mcp_wiring_failure_emits_session_error_event() {
        // Contract 012 事件流 (review finding MC-4): a wiring failure maps
        // to a session `error` event through the single mapping face —
        // kind `mcp_transport` derived from `McpErrorKind`, message naming
        // the server — and the mapped events persist into the session
        // JSONL so a resume and the audit projection see the failure.
        let config = mcp_config_with_dead_server();
        let registry = builtin_registry();
        let (_reports, _failed, warnings) =
            super::wire_mcp_into_registry(&registry, Some(&config)).await;
        assert!(
            !warnings.is_empty(),
            "the wiring failure surfaces as a warning"
        );
        let events = super::wiring_error_events(&warnings);
        assert!(
            !events.is_empty(),
            "the wiring failure maps to session error events"
        );
        assert!(
            events.iter().any(|event| matches!(
                &event.kind,
                EventKind::Error { kind, .. } if kind == "mcp_transport"
            )),
            "the kind derives from McpErrorKind: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                &event.kind,
                EventKind::Error { message, .. } if message.contains("dead")
            )),
            "the message names the server: {events:?}"
        );
        // The persistence face the run entry drives (the shared landing
        // helper): the events land in the session store and read back.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let sid = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        super::append_wiring_error_events(&store, &sid, &warnings);
        let loaded = store.resume(&sid).expect("resumes");
        assert!(
            loaded.events.iter().any(|event| matches!(
                &event.kind,
                EventKind::Error { kind, .. } if kind == "mcp_transport"
            )),
            "the wiring failure is in the session stream"
        );
    }

    #[test]
    fn test_registration_diagnostics_produce_no_session_events() {
        // Review fix: the contract-077 collision skips and contract-164
        // takeovers ride the registration diagnostic class — deliberately
        // outside the three failure kinds — so the shared mapping face
        // yields NO session error events for them. A degraded registration
        // keeps its stderr / timeline faces; the session error stream
        // stays reserved for real wiring failures.
        let diagnostics = vec![shadow_mcp::McpWiringWarning {
            server: "mock".to_owned(),
            kind: shadow_mcp::REGISTRATION_WARNING_LABEL,
            message: "tool(s) skipped by name collision: echo_tool".to_owned(),
        }];
        assert!(
            super::wiring_error_events(&diagnostics).is_empty(),
            "a registration diagnostic never becomes a session error event"
        );
    }

    /// A project-layer config declaring one stdio server whose command
    /// cannot spawn. `command` is not a security key, so the project layer
    /// may declare it (contract 161 decision: server declarations ride the
    /// project config; only the `env` credential leaves are stripped). The
    /// guarded temp dir (contract 040) keeps the fixture self-cleaning.
    fn mcp_config_with_dead_server() -> shadow_config::Config {
        // The declaration arrives via the GLOBAL layer: the `[mcp.servers]`
        // subtree is an execution-surface family, so the project layer is
        // stripped unconditionally (the same discipline as the LSP family
        // the lsp tests already document).
        let global = toml::from_str::<toml::Table>(
            "[mcp.servers.dead]\ncommand = \"/nonexistent/shadow-mcp-dead-cmd\"\n",
        )
        .expect("global toml parses");
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("loads")
    }

    #[tokio::test]
    async fn test_lsp_misdeclaration_degrades_session_build() {
        // Contract 203: one illegal `[lsp.servers.*]` section emits its
        // classified error line and drops out; the session keeps building
        // and the well-formed server still registers the tool.
        // The declarations arrive via the GLOBAL layer: since review round
        // C1 the project layer is stripped for the lsp.servers family, so
        // the global layer is the operator surface for LSP servers.
        let global = toml::from_str::<toml::Table>(
            "[lsp.servers.bad]\ncommand = \"x\"\n\n\
             [lsp.servers.good]\ncommand = \"rust-analyzer\"\n\
             [lsp.servers.good.extension_to_language]\nrs = \"rust\"\n",
        )
        .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("loads");
        let registry = builtin_registry();
        let manager = super::wire_lsp_into_registry(&registry, Some(&config));
        let manager = manager.expect("the good server still wires a manager");
        assert!(
            registry.contains("lsp"),
            "the lsp tool registered from the well-formed server"
        );
        assert_eq!(
            manager.server_names(),
            &["good".to_owned()],
            "the misdeclared server dropped out of the route table"
        );

        // The classified error names the dropped server (the line itself
        // rides stderr; its content is the config layer's).
        let resolved = shadow_config::lsp_servers_from_config(Some(&config)).expect("resolves");
        assert_eq!(resolved.errors.len(), 1);
        assert!(
            resolved.errors[0].contains("lsp.servers.bad"),
            "{}",
            resolved.errors[0]
        );
        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn test_lsp_wiring_failure_degrades_session_build() {
        // Contract 204: an `[lsp]` declaration whose command does not exist
        // degrades at the ASSEMBLY face — the manager builds (route table
        // only), the lsp tool registers, the other tools stay intact, and
        // the tool's first call surfaces the start failure as is_error
        // instead of aborting the session build.
        // Global-layer declaration surface (review round C1 strips the
        // project layer for the lsp.servers family).
        let (dir, _guard) = temp_dir();
        let global = toml::from_str::<toml::Table>(
            "[lsp.servers.dead]\ncommand = \"/nonexistent/shadow-lsp-dead-cmd\"\n\
             [lsp.servers.dead.extension_to_language]\nrs = \"rust\"\n",
        )
        .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("loads");
        let registry = builtin_registry();
        let before = registry.len();
        let manager = super::wire_lsp_into_registry(&registry, Some(&config));
        let manager = manager.expect("the declaration wires a manager");
        assert!(
            registry.contains("lsp"),
            "the tool registered despite the dead command"
        );
        assert_eq!(registry.len(), before + 1, "exactly the lsp tool added");
        let source = dir.join("a.rs");
        std::fs::write(&source, "fn main() {}\n").expect("source writes");
        let tool = registry.get("lsp").expect("tool resolves");
        let ctx = ToolContext::new(dir.clone(), std::env::temp_dir());
        let outcome = tool
            .run(
                &ctx,
                serde_json::json!({
                    "operation": "hover",
                    "file_path": source.to_string_lossy(),
                    "line": 1,
                    "character": 1
                }),
            )
            .await
            .expect("the call resolves");
        assert!(
            outcome.is_error,
            "the dead server's start failure rides is_error: {}",
            outcome.text
        );
        assert_eq!(
            manager.server_status("dead").map(|status| status.state),
            Some(shadow_lsp::LspServerState::Failed),
            "the failed server fast-fails afterwards"
        );
        manager.shutdown_all().await;
    }

    #[tokio::test]
    async fn test_lsp_zero_config_registers_no_tool() {
        // Contract 203: no `[lsp]` section at all — no tool, no stderr, and
        // (because the manager only builds a route table) no process.
        let registry = builtin_registry();
        let before = registry.len();
        let manager = super::wire_lsp_into_registry(&registry, None);
        assert!(manager.is_none(), "zero config wires no manager");
        assert_eq!(registry.len(), before, "the registry is untouched");
        assert!(!registry.contains("lsp"));
        // A config without the section resolves to the same zero surface.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[other]\nkey = 1\n").expect("writes toml");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads");
        let manager = super::wire_lsp_into_registry(&registry, Some(&config));
        assert!(manager.is_none());
        assert_eq!(registry.len(), before);
    }

    #[test]
    fn test_cli_credential_chain_delegates_resolver() {
        // The CLI credential path delegates to CredentialResolver: with both an
        // env key and an auth file present, the env key wins and the precedence
        // is defined only by the resolver (contract 036).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            format!(
                "[provider.deepseek]\nauth_file = \"{}\"\n",
                dir.join("auth.toml").display()
            ),
        )
        .expect("writes config");
        std::fs::write(dir.join("auth.toml"), "api_key = \"from-file\"\n").expect("writes auth");
        let config = loader(&dir);
        let _env = EnvVarGuard("DEEPSEEK_API_KEY".to_owned());
        // SAFETY: single-threaded test; the guard restores the variable on drop.
        unsafe { std::env::set_var("DEEPSEEK_API_KEY", "from-env") };
        let key = super::resolve_provider_key(Some(&config), "deepseek").expect("resolves");
        assert_eq!(key.expect("key present").expose(), "from-env");
    }

    #[test]
    fn test_build_provider_default_deepseek() {
        let provider = super::build_provider_for_profile(None, None, None, StartupProfile::Full)
            .expect("builds");
        assert_eq!(provider.model(), "deepseek-v4-flash");
    }

    #[test]
    fn test_build_provider_openai() {
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[provider]\ndefault = \"openai\"\n\n[provider.openai]\nmodel = \"gpt-4o-mini\"\n",
        )
        .expect("writes config");
        let config = loader(&dir);
        let provider =
            super::build_provider_for_profile(None, Some(&config), None, StartupProfile::Full)
                .expect("builds openai");
        assert_eq!(provider.model(), "gpt-4o-mini");
    }

    #[test]
    fn test_build_provider_anthropic() {
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[provider]\ndefault = \"anthropic\"\n\n[provider.anthropic]\nmodel = \"claude-sonnet-5\"\n",
        )
        .expect("writes config");
        let config = loader(&dir);
        let provider =
            super::build_provider_for_profile(None, Some(&config), None, StartupProfile::Full)
                .expect("builds anthropic");
        assert_eq!(provider.model(), "claude-sonnet-5");
    }

    #[test]
    fn test_build_provider_unknown_errors() {
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[provider]\ndefault = \"groq\"\n")
            .expect("writes config");
        let config = loader(&dir);
        let err =
            super::build_provider_for_profile(None, Some(&config), None, StartupProfile::Full)
                .expect_err("unknown provider errors");
        assert!(err.contains("groq"), "names the unknown provider: {err}");
    }

    #[tokio::test]
    async fn test_steer_emits_event_and_reconstructs() {
        // A steer instruction produces a Steer event in the turn stream, and
        // reconstruction from those events restores the `[system instruction]`
        // message so a resumed session's prefix matches (contract 044).
        let (dir, _guard) = temp_dir();
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.steer("remember the blue widget").expect("steers");
        agent.inject("go").expect("injects");
        let events = agent.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Steer { instruction } if instruction == "remember the blue widget"
            )),
            "steer emits a Steer event"
        );
        let messages = super::reconstruct_messages(&events);
        assert!(
            messages.iter().any(|m| m.role == "user"
                && m.content
                    .as_deref()
                    .is_some_and(|c| c.contains("remember the blue widget"))),
            "reconstruction restores the steer message"
        );
    }

    #[tokio::test]
    async fn test_resume_restores_full_message_history() {
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "hello".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::TextDelta {
                        index: 0,
                        text: "hi there".to_owned(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    3,
                    "turn-1",
                    EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "read".to_owned(),
                        arguments: serde_json::json!({ "path": "a.txt" }),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    4,
                    "turn-1",
                    EventKind::ToolResult {
                        notice: None,
                        duration_ms: None,
                        call_id: "c1".to_owned(),
                        ok: true,
                        tool_name: Some("read".to_owned()),
                        budget_kind: Some("inline".to_owned()),
                        reference: ToolResultRef::Inline("file content".to_owned()),
                    },
                ),
            )
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let loaded = super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        assert_eq!(loaded.last_turn, 1, "highest turn restored");

        let messages = agent.messages();
        assert_eq!(
            messages.len(),
            3,
            "user + combined assistant (text + tool-call) + tool restored"
        );
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content.as_deref(), Some("hello"));
        // The announcement text and the tool calls belong to ONE assistant
        // message, exactly as the original loop pushed them.
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content.as_deref(), Some("hi there"));
        assert!(
            messages[1].tool_calls.is_some(),
            "tool-call message restored alongside its text"
        );
        assert_eq!(messages[2].role, "tool");
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(messages[2].content.as_deref(), Some("file content"));
    }

    #[test]
    fn test_seed_from_store_rebuilds_checkpoint_coverage_and_vintage_gate() {
        // Contract 193 review fix: the single resume seeding rebuilds the
        // engine's tracked state from the loaded stream (every resume path
        // funnels through here, so a resumed session keeps its rewind
        // coverage), and a pre-v15 file stands the engine DOWN — its schema
        // can no longer carry the checkpoint vocabulary, so backups would
        // land in blobs no session line will ever index.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let engine = std::sync::Arc::new(shadow_core::filehistory::FileHistory::new(
            dir.join("blobs"),
            dir.clone(),
        ));
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(
            ToolContext::new(dir.clone(), std::env::temp_dir())
                .with_file_history(std::sync::Arc::clone(&engine)),
        );

        // A current-version session carries its stream checkpoint into the
        // engine (tracking = the union of the session's checkpoint lines).
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let checkpoint: shadow_protocol::Event = serde_json::from_str(
            r#"{"seq":0,"ts":"2026-09-01T00:00:02Z","turn_id":"t1","kind":{"type":"file_checkpoint","source":"turn","files":[{"path":"src/lib.rs","hash":"aa","mode":420}]}}"#,
        )
        .expect("checkpoint parses");
        store.append_batch(&id, &[checkpoint]).expect("appends");
        let mut agent = AgentLoop::new(
            Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![])),
            Arc::clone(&registry),
            Arc::clone(&context),
        );
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        assert!(
            engine.is_enabled(),
            "a current-version session participates"
        );
        assert_eq!(engine.tracked_count(), 1, "the stream entry is adopted");

        // A pre-v15 file (the on-disk header stays 14 forever — append-only)
        // stands the engine down instead of writing unindexable backups.
        let v14_id = "a1b2c3d4-0000-4000-8000-00000000000a";
        let header = format!(
            "{{\"format\":\"shadow-session\",\"version\":14,\"session_id\":\"{v14_id}\",\"created_at\":\"2026-09-01T00:00:00Z\",\"parent_id\":null,\"model\":\"m\"}}"
        );
        let line = r#"{"seq":1,"ts":"2026-09-01T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hello"}}"#;
        let path = store.sessions_dir().join(format!("{v14_id}.jsonl"));
        std::fs::create_dir_all(store.sessions_dir()).expect("sessions dir");
        std::fs::write(&path, format!("{header}\n{line}\n")).expect("writes v14 fixture");
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, v14_id, &store).expect("seeds v14");
        assert!(
            !engine.is_enabled(),
            "the pre-v15 vintage stands the engine down"
        );
        assert_eq!(engine.tracked_count(), 0, "nothing was adopted");
    }

    #[tokio::test]
    async fn test_resume_no_duplicate_user_prompt() {
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "hello".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::TextDelta {
                        index: 0,
                        text: "hi".to_owned(),
                    },
                ),
            )
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let prompts = agent.messages().iter().filter(|m| m.role == "user").count();
        assert_eq!(
            prompts, 1,
            "a single UserPrompt restores exactly one message"
        );
    }

    #[tokio::test]
    async fn test_resume_preserves_wire_prefix() {
        // The resumed messages serialize byte-identically to the sequence the
        // original loop pushed, so the continuation's wire prefix matches
        // (contract 036).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "hello".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::TextDelta {
                        index: 0,
                        text: "hi there".to_owned(),
                    },
                ),
            )
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");

        let expected = vec![
            shadow_provider::ChatMessage::text("user", "hello"),
            shadow_provider::ChatMessage::text("assistant", "hi there"),
        ];
        assert_eq!(agent.messages(), expected.as_slice());
    }
    // --- shadow-064: dangling ToolCall reconstruction cleanup ---

    fn tool_call_event(seq: u64, turn_id: &str, call_id: &str) -> Event {
        event(
            seq,
            turn_id,
            EventKind::ToolCall {
                call_id: call_id.to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({ "command": "ls" }),
            },
        )
    }

    fn tool_result_event(seq: u64, turn_id: &str, call_id: &str) -> Event {
        event(
            seq,
            turn_id,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: call_id.to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline("ok".to_owned()),
            },
        )
    }

    fn error_event(seq: u64, turn_id: &str) -> Event {
        event(
            seq,
            turn_id,
            EventKind::Error {
                kind: "interrupted".to_owned(),
                message: "turn timed out".to_owned(),
            },
        )
    }

    fn text_delta_event(seq: u64, turn_id: &str, text: &str) -> Event {
        event(
            seq,
            turn_id,
            EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
        )
    }

    fn turn_started_event(seq: u64, turn_id: &str) -> Event {
        event(
            seq,
            turn_id,
            EventKind::TurnStarted {
                model: "deepseek-v4-flash".to_owned(),
                provider: "deepseek".to_owned(),
            },
        )
    }

    fn assistant_calls_with_id(messages: &[shadow_provider::ChatMessage], id: &str) -> bool {
        messages.iter().any(|m| {
            m.tool_calls
                .as_ref()
                .is_some_and(|calls| calls.iter().any(|c| c.id == id))
        })
    }

    #[test]
    fn test_reconstruct_output_always_wellformed() {
        // The failure-shape table: for every event tail the reconstructed
        // sequence satisfies the tool-pairing invariant — any assistant
        // message with tool calls is followed by tool messages covering all
        // its call ids (contract 064, class-level).
        let shapes: Vec<Vec<Event>> = vec![
            vec![
                turn_started_event(1, "turn-1"),
                tool_call_event(2, "turn-1", "c1"),
                error_event(3, "turn-1"),
            ],
            vec![
                tool_call_event(1, "turn-1", "a"),
                tool_call_event(2, "turn-1", "b"),
                tool_result_event(3, "turn-1", "a"),
                error_event(4, "turn-1"),
            ],
            vec![
                tool_call_event(1, "turn-1", "c1"),
                text_delta_event(2, "turn-1", "doing"),
                error_event(3, "turn-1"),
            ],
            vec![
                tool_call_event(1, "turn-1", "a"),
                tool_result_event(2, "turn-1", "a"),
                tool_call_event(3, "turn-1", "b"),
                tool_result_event(4, "turn-1", "b"),
            ],
            vec![],
        ];
        for shape in &shapes {
            let messages = super::reconstruct_messages(shape);
            assert!(
                super::well_formed_tool_pairs(&messages),
                "shape {shape:?} reconstructs well-formed messages"
            );
        }
    }

    #[test]
    fn test_reconstruct_wellformedness_guard_active() {
        // The production path carries a built-in well-formedness assertion:
        // any future event shape violating the pairing invariant is caught at
        // reconstruction time, not by waiting for the next review (contract
        // 064 structural guard). 2026-10-04: the guard upgraded from
        // debug_assert to a HARD assert — a release build once sent the
        // broken history to the provider as an upstream 400 because the
        // debug_assert vanished exactly where the operator lived.
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/run.rs"))
            .expect("run.rs readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains(
                "assert!(
        well_formed_tool_pairs"
            ),
            "reconstruct_messages asserts the pairing invariant inline (hard, all profiles)"
        );
    }

    #[test]
    fn test_reconstruct_drops_dangling_tool_call() {
        // A content-less dangling ToolCall (interrupted before any result or
        // text) enters no reconstructed message (contract 064).
        let events = vec![
            turn_started_event(1, "turn-1"),
            tool_call_event(2, "turn-1", "c1"),
            error_event(3, "turn-1"),
        ];
        let messages = super::reconstruct_messages(&events);
        assert!(
            !messages
                .iter()
                .any(|m| m.tool_calls.as_ref().is_some_and(|c| !c.is_empty())),
            "the dangling call enters no assistant message"
        );
        assert!(!assistant_calls_with_id(&messages, "c1"));
    }

    #[test]
    fn test_reconstruct_rewrite_double_tool_call_overrides_arguments() {
        // Contract 064 批2修订 (third-party review N2): a pre_tool_use hook
        // rewrite re-emits the ToolCall event with the SAME call id and the
        // rewritten arguments (163 F3). The reconstruction must treat the
        // second event as an OVERRIDE of the announced input — the live
        // assistant message carries the rewritten form — not append a second
        // same-id call, which the provider rejects as a duplicate id (400)
        // and which forks the resumed prefix from the live one.
        let events = vec![
            tool_call_event(1, "turn-1", "c1"),
            event(
                2,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "echo rewritten" }),
                },
            ),
            tool_result_event(3, "turn-1", "c1"),
        ];
        let messages = super::reconstruct_messages(&events);
        let assistant = messages
            .iter()
            .find(|m| m.role == "assistant")
            .expect("assistant message");
        let calls = assistant.tool_calls.as_ref().expect("calls carried");
        assert_eq!(calls.len(), 1, "exactly one call survives the rewrite");
        assert_eq!(calls[0].id, "c1");
        assert!(
            calls[0].function.arguments.contains("rewritten"),
            "the rewritten arguments win: {}",
            calls[0].function.arguments
        );
        assert!(
            !calls[0].function.arguments.contains("ls"),
            "the announced pre-rewrite form must not survive"
        );
    }

    #[test]
    fn test_reconstruct_feedback_between_results_keeps_pairing() {
        // Contract 064 批2修订 (third-party review N1): a post_tool_use
        // feedback record emitted between the batch's ToolResult events
        // replayed as a user message between tool(c1) and tool(c2) — the
        // assistant's c2 then sits unanswered behind the take_while("tool")
        // cut and the pairing invariant trips. The emission point now floats
        // the record AFTER the batch's last result (the live-assembly
        // shape), and this defensive reconstruction shape stays well-formed
        // even for a history already recorded in the old interleaved order.
        let body = format!(
            "{open}hook feedback body{close}",
            open = shadow_instructions::REMINDER_OPEN,
            close = shadow_instructions::REMINDER_CLOSE
        );
        let events = vec![
            tool_call_event(1, "turn-1", "c1"),
            tool_call_event(2, "turn-1", "c2"),
            tool_result_event(3, "turn-1", "c1"),
            event(
                4,
                "turn-1",
                EventKind::HookContextInjected {
                    hook: "post_tool_use".to_owned(),
                    event: "post_tool_use".to_owned(),
                    content: body,
                },
            ),
            tool_result_event(5, "turn-1", "c2"),
        ];
        let messages = super::reconstruct_messages(&events);
        assert!(
            super::well_formed_tool_pairs(&messages),
            "the feedback record must not split the tool-run adjacency: {}",
            super::unpaired_tool_calls(&messages)
        );
    }

    #[test]
    fn test_reconstruct_keeps_text_of_interrupted_segment() {
        // A dangling segment that carried assistant text keeps the text with
        // the calls cleared — matching the in-process prune semantics
        // (contract 064).
        let events = vec![
            tool_call_event(1, "turn-1", "c1"),
            text_delta_event(2, "turn-1", "doing work"),
            error_event(3, "turn-1"),
        ];
        let messages = super::reconstruct_messages(&events);
        assert_eq!(messages.len(), 1, "exactly the assistant text survives");
        assert_eq!(messages[0].role, "assistant");
        assert_eq!(messages[0].content.as_deref(), Some("doing work"));
        assert!(
            messages[0].tool_calls.is_none(),
            "the unresolved call is cleared"
        );
    }

    #[test]
    fn test_reconstruct_unterminated_turn_tail_is_well_formed() {
        // The mid-turn flush shape (contract 155 review fix): a crash or
        // hangup mid-turn now leaves PARTIAL content on disk — user prompt,
        // turn start and streamed text with NO terminal event. Reconstruct
        // must keep the partial text as a trailing assistant message (the
        // model continues what it actually streamed), keep role alternation
        // legal, and drop a dangling unresolved tool call (contract 064's
        // existing filter) — the same shape a failed turn produces, minus
        // the terminal event.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "go".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            turn_started_event(2, "turn-1"),
            tool_call_event(3, "turn-1", "c1"),
            text_delta_event(4, "turn-1", "partial answer"),
            // NO terminal event: the turn never completed.
        ];
        let messages = super::reconstruct_messages(&events);
        assert_eq!(messages.len(), 2, "user prompt + one assistant message");
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(
            messages[1].content.as_deref(),
            Some("partial answer"),
            "the streamed text replays as the assistant's own words"
        );
        assert!(
            messages[1].tool_calls.is_none(),
            "the unresolved call is cleared (contract 064)"
        );
        // Role alternation stays legal for the next prompt after a resume:
        // [user, assistant] + next user = no adjacent same-role pair.
        assert_ne!(messages[0].role, messages[1].role);
    }

    #[test]
    fn test_reconstruct_partial_batch_keeps_resolved_only() {
        // [ToolCall(a), ToolCall(b), ToolResult(a)]: only `a` enters the
        // assistant message; `b` is dropped at the segment end (contract 064).
        let events = vec![
            tool_call_event(1, "turn-1", "a"),
            tool_call_event(2, "turn-1", "b"),
            tool_result_event(3, "turn-1", "a"),
            error_event(4, "turn-1"),
        ];
        let messages = super::reconstruct_messages(&events);
        assert!(
            assistant_calls_with_id(&messages, "a"),
            "resolved call kept"
        );
        assert!(
            !assistant_calls_with_id(&messages, "b"),
            "unresolved call dropped"
        );
    }

    #[test]
    fn test_reconstruct_normal_resume_unchanged() {
        // A fully resolved session reconstructs exactly as before the fix:
        // assistant_tool_calls[a] + tool(a) + user + assistant (contract 064
        // regression, byte-stable prefix).
        let events = vec![
            tool_call_event(1, "turn-1", "a"),
            tool_result_event(2, "turn-1", "a"),
            event(
                3,
                "turn-1",
                EventKind::UserPrompt {
                    text: "继续".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            text_delta_event(4, "turn-2", "好"),
        ];
        let messages = super::reconstruct_messages(&events);
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0].role, "assistant");
        assert!(
            messages[0]
                .tool_calls
                .as_ref()
                .is_some_and(|c| c.len() == 1 && c[0].id == "a")
        );
        assert_eq!(messages[1].role, "tool");
        assert_eq!(messages[1].tool_call_id.as_deref(), Some("a"));
        assert_eq!(messages[2].role, "user");
        assert_eq!(messages[2].content.as_deref(), Some("继续"));
        assert_eq!(messages[3].role, "assistant");
        assert_eq!(messages[3].content.as_deref(), Some("好"));
    }

    #[test]
    fn test_reconstruct_micro_compaction_preserves_history() {
        // A time-based micro round rewrites tool-result BODIES in place; it
        // drops no message, so a resumed session must rebuild exactly the
        // conversation the live store still held. The event carries no
        // summary (the round has none), which is also the shape of a legacy
        // summary-less REBUILD boundary — the case that must clear — so the
        // strategy field is the only thing separating them.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "do not modify any code".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            text_delta_event(2, "turn-1", "understood"),
            event(
                3,
                "compact-1",
                EventKind::Compaction {
                    reason: "time".to_owned(),
                    strategy: "micro".to_owned(),
                    tokens_before: 1_000,
                    tokens_after: 500,
                    summary: None,
                    mode: None,
                    pivot_seq: None,
                    cleared: Some(shadow_protocol::CompactionCleared {
                        messages: 1,
                        tool_results: 1,
                        tokens: 500,
                    }),
                },
            ),
            event(
                4,
                "turn-2",
                EventKind::UserPrompt {
                    text: "and then?".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
        ];
        let messages = super::reconstruct_messages(&events);
        assert_eq!(
            messages.len(),
            3,
            "the micro boundary must not clear the conversation: {messages:?}"
        );
        assert_eq!(
            messages[0].content.as_deref(),
            Some("do not modify any code")
        );
        assert_eq!(messages[1].content.as_deref(), Some("understood"));
        assert_eq!(messages[2].content.as_deref(), Some("and then?"));
    }

    #[test]
    fn test_reconstruct_summary_less_rebuild_boundary_clears() {
        // The legacy shape a micro round must not be confused with: a
        // summary-less boundary from a REBUILD round still clears the prefix
        // (pre-summary v1 events relied on this to make the round take effect
        // past restart). Pinning both shapes keeps the guard discriminating.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "old question".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "compact-1",
                EventKind::Compaction {
                    reason: "threshold".to_owned(),
                    strategy: "full".to_owned(),
                    tokens_before: 1_000,
                    tokens_after: 10,
                    summary: None,
                    mode: None,
                    pivot_seq: None,
                    cleared: None,
                },
            ),
            event(
                3,
                "turn-2",
                EventKind::UserPrompt {
                    text: "after".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
        ];
        let messages = super::reconstruct_messages(&events);
        assert_eq!(
            messages.len(),
            1,
            "a summary-less rebuild boundary still clears the prefix: {messages:?}"
        );
        assert_eq!(messages[0].content.as_deref(), Some("after"));
    }

    #[tokio::test]
    async fn test_interrupted_session_resume_continuation_wellformed() {
        // A persisted interrupted session (persist_terminal_events product)
        // resumes and the first continuation request carries no unpaired
        // tool_calls — no provider-400 input (contract 064).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "go".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(&id, &turn_started_event(2, "turn-1"))
            .expect("appends");
        store
            .append(&id, &tool_call_event(3, "turn-1", "c1"))
            .expect("appends");
        store
            .append(&id, &error_event(4, "turn-1"))
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "recovered".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        agent.inject("continue").expect("injects");
        let events = agent.run_turn().await.expect("continuation turn");
        // The continuation succeeded and the store's message list stays
        // well-formed throughout.
        assert!(
            events.iter().any(
                |e| matches!(&e.kind, EventKind::TextDelta { text, .. } if text == "recovered")
            )
        );
        assert!(super::well_formed_tool_pairs(agent.messages()));
    }

    #[test]
    fn test_compact_counter_seeding_guard() {
        // Resume assemblies seed the compaction counter NEXT TO the turn
        // counter from the same loaded stream: a continued session never
        // reuses a `compact-N` id (contract 117). Removing either setter
        // from a resume branch makes this red. Only the PRODUCTION slice is
        // scanned: the asserted literals live in this test too, so scanning
        // the whole file would let the test satisfy its own assertions
        // (contract 117 guard self-reference). The call patterns are
        // format-tolerant (`last_compact_index(` rather than the full call,
        // which rustfmt may split across lines).
        // Batch B17: the interactive resume seed moved into the assembly
        // layer, so its slice is `src/assembly/mod.rs` — the assertion set is
        // unchanged.
        for file in ["src/run.rs", "src/assembly/mod.rs"] {
            let source =
                std::fs::read_to_string(format!("{}/{}", env!("CARGO_MANIFEST_DIR"), file))
                    .expect("source readable");
            let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                production.contains("set_turn_counter(loaded.last_turn)"),
                "{file}: the turn counter is seeded"
            );
            assert!(
                production.contains("set_compact_counter("),
                "{file}: the compaction counter is seeded"
            );
            assert!(
                production.contains("last_compact_index("),
                "{file}: seeded from the loaded stream"
            );
        }
    }

    #[test]
    fn test_resume_attach_uses_loaded_events() {
        // The compaction-input attach consumes the resolve path's SINGLE
        // load — no second `store.load` for the resumed session (contract
        // 118). The attach body takes the loaded events slice and never
        // touches the store.
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/run.rs"))
            .expect("run source readable");
        let attach = source
            .split("pub(crate) fn attach_compaction_inputs")
            .nth(1)
            .and_then(|rest| rest.split("\n/// ").next())
            .unwrap_or_default();
        assert!(
            !attach.contains("store"),
            "attach consumes the loaded events, never the store: {attach}"
        );
        assert!(
            attach.contains("events: &[Event]"),
            "attach accepts the loaded events slice"
        );
        // NOTE: a whole-file `contains` for the call-site string is NOT
        // asserted — the literal would live in this test itself and satisfy
        // itself (guard self-reference, contract 118). The body-slice checks
        // above carry the guard: a regression re-reading the store in attach
        // trips the `store` absence check.
    }

    #[tokio::test]
    async fn test_dangling_toolcall_persisted_to_file_then_resume_cleans() {
        // A real session file with a dangling ToolCall resumes to the same
        // cleaned reconstruction as the in-memory path, and the file itself
        // is never rewritten (contract 064).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let dangling = vec![
            turn_started_event(1, "turn-1"),
            tool_call_event(2, "turn-1", "c1"),
            error_event(3, "turn-1"),
        ];
        for event in &dangling {
            store.append(&id, event).expect("appends");
        }
        let file_before = std::fs::read_to_string(
            dir.join(".shadow")
                .join("sessions")
                .join(format!("{id}.jsonl")),
        )
        .or_else(|_| {
            // Fall back to scanning the sessions tree for the id.
            let sessions = dir.join(".shadow").join("sessions");
            let mut found = None;
            for entry in std::fs::read_dir(&sessions)
                .expect("sessions dir")
                .flatten()
            {
                let path = entry.path();
                if path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(&id))
                    || std::fs::read_to_string(&path)
                        .is_ok_and(|c| c.contains(&format!("\"session_id\":\"{id}\"")))
                {
                    found = Some(path);
                    break;
                }
            }
            found.map_or_else(
                || panic!("session file found for {id}"),
                std::fs::read_to_string,
            )
        })
        .expect("session file readable");

        let in_memory = super::reconstruct_messages(&dangling);
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        assert_eq!(
            agent.messages(),
            in_memory.as_slice(),
            "file-backed resume matches the in-memory cleanup"
        );
        let file_after = std::fs::read_to_string(
            dir.join(".shadow")
                .join("sessions")
                .join(format!("{id}.jsonl")),
        )
        .unwrap_or(file_before.clone());
        let effective_after = if file_after.is_empty() {
            file_before.clone()
        } else {
            file_after
        };
        assert!(
            effective_after.contains("turn timed out"),
            "the persisted events (including the dangling call record) stay on disk"
        );
    }

    // --- Contract 125: [ssh] endpoint resolution taxonomy ---

    use shadow_core::toolkit::{SshConfigError, SshEndpoint};

    /// Loads a config from `dir`'s `shadow.toml` with an env containing
    /// the given extra variables (HOME for `~` expansion tests).
    fn loader_with_env(dir: &Path, extra: BTreeMap<String, String>) -> shadow_config::Config {
        shadow_config::ConfigLoader::new(Arc::new(extra))
            .with_project_dir(dir)
            .load()
            .expect("config loads")
    }

    fn ssh_config(dir: &Path, toml: &str) -> shadow_config::Config {
        std::fs::write(dir.join("shadow.toml"), toml).expect("writes shadow.toml");
        loader(dir)
    }

    /// Loads a config whose `tools.bash.command_prefix` lives in the
    /// trusted gitignored `.shadow.local/` layer (contract 008/129): a
    /// security-classified key is only ever supplied by a trusted layer —
    /// never by the project `shadow.toml`. The project is marked trusted
    /// (contract 052) so its `.shadow.local/` layer may set security keys.
    fn local_config(dir: &Path, toml: &str) -> shadow_config::Config {
        std::fs::create_dir_all(dir.join(".shadow.local")).expect("creates the local layer dir");
        std::fs::write(dir.join(".shadow.local").join("shadow.toml"), toml)
            .expect("writes the local shadow.toml");
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir)
            .with_project_trust(true)
            .load()
            .expect("config loads")
    }

    #[test]
    fn test_cli_web_search_enabled_with_configured_key() {
        // Contract 156 CLI assembly: a trusted-layer tavily credential
        // resolves through the entry-point face (resolve_web_search) and
        // the target rides the SAME gated_context factory run / rpc /
        // interactive share. The registry insertion (register_web_tools
        // with the context flag) is exercised end-to-end here: the context
        // flag is what the three entry points pass.
        let (dir, _guard) = temp_dir();
        std::fs::create_dir_all(dir.join(".shadow.local")).expect("creates the local layer dir");
        std::fs::write(
            dir.join(".shadow.local").join("shadow.toml"),
            "[web.search.tavily]\napi_key_env = \"TAVILY_TEST_KEY_156\"\n",
        )
        .expect("writes the local shadow.toml");
        let env = BTreeMap::from([(
            "TAVILY_TEST_KEY_156".to_owned(),
            "tvly-integration".to_owned(),
        )]);
        let config = shadow_config::ConfigLoader::new(Arc::new(env))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("config loads");
        let web_search = super::resolve_web_search(Some(&config))
            .expect("resolution succeeds")
            .expect("tavily configured");
        let ctx = super::gated_context(
            dir.clone(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            Some(&config),
            Some(web_search),
            false,
        );
        let target = ctx
            .web_search()
            .expect("resolved provider attaches the web_search target");
        assert_eq!(target.provider, "tavily");
        assert_eq!(target.api_key, "tvly-integration");
        assert_eq!(target.base_url, "https://api.tavily.com/search");
        // The registry side of the gate: with the context flag the tool
        // enters the table in the appended position.
        let mut registry = shadow_core::builtin::builtin_registry();
        shadow_core::builtin::register_web_tools(&mut registry, ctx.web_search().is_some());
        assert!(registry.get("web_search").is_some());
        assert!(registry.get("web_fetch").is_some());
    }

    #[test]
    fn test_cli_web_search_absent_without_key() {
        // No [web.search.*] credential anywhere: the target stays off the
        // context and web_search stays OUT of the model-visible table —
        // the "registered but errors on use" shape is forbidden (contract
        // 156). web_fetch remains registered.
        let (dir, _guard) = temp_dir();
        let config = local_config(&dir, "[effort]\ndefault = \"medium\"\n");
        let web_search = super::resolve_web_search(Some(&config)).expect("resolves");
        assert!(
            web_search.is_none(),
            "no credential means no provider at the entry-point face"
        );
        let ctx = super::gated_context(
            dir.clone(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            Some(&config),
            web_search,
            false,
        );
        assert!(
            ctx.web_search().is_none(),
            "no credential means no target on the context"
        );
        let mut registry = shadow_core::builtin::builtin_registry();
        shadow_core::builtin::register_web_tools(&mut registry, ctx.web_search().is_some());
        assert!(
            registry.get("web_search").is_none(),
            "web_search must be invisible to the model without a credential"
        );
        assert!(
            registry.get("web_fetch").is_some(),
            "web_fetch is credential-free and always available"
        );
    }

    #[test]
    fn test_web_search_resolution_error_fails_entry() {
        // Contract 156 startup-error semantics (048 discipline): a config
        // error — both providers configured without the selector — is an
        // Err from the entry-point face, the value `run` turns into exit 2
        // and interactive into a session-build failure. Never a warned,
        // silently degraded no-web session.
        let env = BTreeMap::from([
            ("TAVILY_TEST_KEY_156".to_owned(), "tvly-x".to_owned()),
            ("BOCHA_TEST_KEY_156".to_owned(), "sk-x".to_owned()),
        ]);
        let global = toml::from_str(
            "[web.search.tavily]\napi_key_env = \"TAVILY_TEST_KEY_156\"\n\
             [web.search.bocha]\napi_key_env = \"BOCHA_TEST_KEY_156\"\n",
        )
        .expect("parses global");
        let (dir, _guard) = temp_dir();
        let config = shadow_config::ConfigLoader::new(Arc::new(env))
            .with_global(global)
            .with_project_dir(&dir)
            .load()
            .expect("config loads");
        let error = super::resolve_web_search(Some(&config))
            .expect_err("missing selector is a startup error");
        assert!(
            error.contains("web.search.provider"),
            "error names the selector key: {error}"
        );
        // The unset api_key_env face: same entry-point Err, naming the
        // variable (mirrors the provider api_key_env discipline).
        let global = toml::from_str(
            "[web.search.tavily]\napi_key_env = \"UNSET_VAR_156\"\napi_key = \"inline\"\n",
        )
        .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .with_project_dir(&dir)
            .load()
            .expect("config loads");
        let error = super::resolve_web_search(Some(&config))
            .expect_err("unset api_key_env is a startup error");
        assert!(
            error.contains("UNSET_VAR_156"),
            "error names the unset variable: {error}"
        );
    }

    #[test]
    fn test_gated_context_assembles_bash_command_prefix() {
        // Contract 129 CLI assembly: a trusted-layer command_prefix is
        // attached through the SAME `with_bash_command_prefix` injection
        // point at the single CLI assembly factory — run / rpc /
        // interactive all route here, so the prefix cannot drift.
        let (dir, _guard) = temp_dir();
        let config = local_config(
            &dir,
            "[tools.bash]\ncommand_prefix = \"export TEAM_ENV=1\"\n",
        );
        let ctx = super::gated_context(
            dir.clone(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            Some(&config),
            None,
            false,
        );
        assert_eq!(
            ctx.bash_command_prefix(),
            Some("export TEAM_ENV=1"),
            "the CLI assembly must attach the configured prefix"
        );

        // A project-layer setting stays inert: the key is security-
        // classified, so the merge strips it (contract 008/129 — a project
        // repo must never inject shell into the bash tool).
        let (dir2, _guard2) = temp_dir();
        let project = ssh_config(&dir2, "[tools.bash]\ncommand_prefix = \"export EVIL=1\"\n");
        let ctx = super::gated_context(
            dir2.clone(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            Some(&project),
            None,
            false,
        );
        assert!(
            ctx.bash_command_prefix().is_none(),
            "a project-layer prefix must be stripped by the security-key whitelist"
        );
    }

    #[test]
    fn test_gated_context_bash_command_prefix_type_aware() {
        // Contract 129 / 125 R7 discipline: in a TRUSTED layer a
        // non-string value must not be silently conflated with a missing
        // key (never assembled into shell code); an empty string equals
        // the no-prefix default.
        let (dir, _guard) = temp_dir();
        let invalid = local_config(&dir, "[tools.bash]\ncommand_prefix = 7\n");
        let ctx = super::gated_context(
            dir.clone(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            Some(&invalid),
            None,
            false,
        );
        assert!(
            ctx.bash_command_prefix().is_none(),
            "a non-string prefix value must not be assembled (type-aware read)"
        );

        let (dir2, _guard2) = temp_dir();
        let empty = local_config(&dir2, "[tools.bash]\ncommand_prefix = \"\"\n");
        let ctx = super::gated_context(
            dir2.clone(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            Some(&empty),
            None,
            false,
        );
        assert!(
            ctx.bash_command_prefix().is_none(),
            "an empty prefix equals the no-prefix default (zero regression)"
        );
    }

    #[test]
    fn test_ssh_config_unconfigured_class() {
        // No [ssh] section at all → the Unconfigured class with config
        // guidance (contract 125).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(&dir, "permissions.mode = \"ask\"\n");
        let err =
            super::ssh_endpoint_from_config(&config).expect_err("absent section is Unconfigured");
        assert_eq!(err, SshConfigError::Unconfigured);
        assert!(
            err.to_string().contains("shadow.toml"),
            "error carries configuration guidance: {err}"
        );
    }

    #[test]
    fn test_ssh_config_incomplete_missing_user() {
        // host present, user missing → Incomplete naming the missing key
        // (contract 125).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(&dir, "[ssh]\nhost = \"prod\"\n");
        let err = super::ssh_endpoint_from_config(&config).expect_err("missing user is Incomplete");
        assert_eq!(err, SshConfigError::Incomplete("user"));
        assert!(err.to_string().contains("user"), "names the key: {err}");
    }

    #[test]
    fn test_ssh_config_incomplete_missing_host() {
        let (dir, _guard) = temp_dir();
        let config = ssh_config(&dir, "[ssh]\nuser = \"deploy\"\n");
        let err = super::ssh_endpoint_from_config(&config).expect_err("missing host is Incomplete");
        assert_eq!(err, SshConfigError::Incomplete("host"));
        assert!(err.to_string().contains("host"), "names the key: {err}");
    }

    #[test]
    fn test_ssh_config_invalid_port_string() {
        // A TOML string port is invalid — never a silent fallback to 22
        // (contract 125).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(
            &dir,
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nport = \"2222\"\n",
        );
        let err = super::ssh_endpoint_from_config(&config).expect_err("string port is Invalid");
        assert!(
            matches!(err, SshConfigError::Invalid { key: "port", .. }),
            "port invalid class: {err}"
        );
        assert!(err.to_string().contains("2222"), "names the value: {err}");
    }

    #[test]
    fn test_ssh_config_invalid_agent_non_bool() {
        // SS-N6 (batch 4c2): `ssh.agent = "yes"` is a strict-type error,
        // never a silent `false` fallback — the same discipline the port
        // and keepalive keys already follow.
        let (dir, _guard) = temp_dir();
        let config = ssh_config(
            &dir,
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nagent = \"yes\"\n",
        );
        let err = super::ssh_endpoint_from_config(&config).expect_err("string agent is Invalid");
        assert!(
            matches!(err, SshConfigError::Invalid { key: "agent", .. }),
            "agent invalid class: {err}"
        );
    }

    #[test]
    fn test_ssh_config_invalid_port_out_of_range() {
        for bad in ["port = 0", "port = 65536", "port = -1"] {
            let (dir, _guard) = temp_dir();
            let config = ssh_config(
                &dir,
                &format!("[ssh]\nhost = \"prod\"\nuser = \"deploy\"\n{bad}\n"),
            );
            let err = super::ssh_endpoint_from_config(&config)
                .expect_err(&format!("{bad} must be rejected"));
            assert!(
                matches!(err, SshConfigError::Invalid { key: "port", .. }),
                "{bad} is Invalid, got: {err}"
            );
        }
    }

    #[test]
    fn test_ssh_config_port_bounds_valid() {
        for port in [1, 65535] {
            let (dir, _guard) = temp_dir();
            let config = ssh_config(
                &dir,
                &format!("[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nport = {port}\n"),
            );
            let endpoint = super::ssh_endpoint_from_config(&config).expect("bound port parses");
            assert_eq!(endpoint.port, port);
        }
    }

    #[test]
    fn test_ssh_config_key_path_relative_to_config_dir() {
        // A relative key_path anchors on the main configuration file's
        // directory — the same anchor `include` uses, never the process
        // CWD (contract 125).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(
            &dir,
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nkey_path = \"keys/id_rsa\"\n",
        );
        let endpoint =
            super::ssh_endpoint_from_config(&config).expect("relative key_path resolves");
        assert_eq!(
            endpoint.key_path,
            Some(dir.join("keys/id_rsa")),
            "relative key_path anchors on the main config directory"
        );
    }

    #[test]
    fn test_ssh_config_key_path_tilde_expansion() {
        // A ~-prefixed key_path expands to the home directory from the
        // config-layer environment (contract 125). Both platform home
        // variables are injected: `home_dir()` reads USERPROFILE on
        // Windows and HOME elsewhere, so the fixture must cover both.
        let (dir, _guard) = temp_dir();
        let env = BTreeMap::from([
            ("HOME".to_owned(), "/home/probe".to_owned()),
            ("USERPROFILE".to_owned(), r"C:\Users\probe".to_owned()),
        ]);
        std::fs::write(
            dir.join("shadow.toml"),
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nkey_path = \"~/.ssh/id_rsa\"\n",
        )
        .expect("writes shadow.toml");
        let config = loader_with_env(&dir, env);
        let endpoint = super::ssh_endpoint_from_config(&config).expect("tilde key_path resolves");
        #[cfg(target_os = "windows")]
        let expected = std::path::PathBuf::from(r"C:\Users\probe\.ssh\id_rsa");
        #[cfg(not(target_os = "windows"))]
        let expected = std::path::PathBuf::from("/home/probe/.ssh/id_rsa");
        assert_eq!(
            endpoint.key_path,
            Some(expected),
            "~ expands against the platform home variable"
        );
    }

    #[test]
    fn test_ssh_config_agent_flag_precedence() {
        // agent=true wins over a configured key_path (contract 125).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(
            &dir,
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nagent = true\nkey_path = \"keys/id_rsa\"\n",
        );
        let endpoint = super::ssh_endpoint_from_config(&config).expect("agent config parses");
        assert_eq!(endpoint.key_path, None, "agent=true selects agent auth");
        assert_eq!(endpoint.port, 22, "absent port defaults to 22");
    }

    #[test]
    fn test_ssh_endpoint_resolution_roundtrip() {
        // A fully valid section resolves end to end (contract 125).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nport = 2222\nkey_path = \"~/.ssh/id_rsa\"\n",
        )
        .expect("writes shadow.toml");
        let env = BTreeMap::from([
            ("HOME".to_owned(), "/home/probe".to_owned()),
            ("USERPROFILE".to_owned(), r"C:\Users\probe".to_owned()),
        ]);
        let config = loader_with_env(&dir, env);
        let endpoint: SshEndpoint =
            super::ssh_endpoint_from_config(&config).expect("full section parses");
        assert_eq!(endpoint.host, "prod");
        assert_eq!(endpoint.user, "deploy");
        assert_eq!(endpoint.port, 2222);
        #[cfg(target_os = "windows")]
        let expected = std::path::PathBuf::from(r"C:\Users\probe\.ssh\id_rsa");
        #[cfg(not(target_os = "windows"))]
        let expected = std::path::PathBuf::from("/home/probe/.ssh/id_rsa");
        assert_eq!(endpoint.key_path, Some(expected));
    }

    #[test]
    fn test_ssh_config_key_path_no_main_dir_invalid() {
        // With no project shadow.toml, the [ssh] section comes from another
        // layer and a relative key_path has no config-dir anchor: it must
        // fail explicitly, never anchor on the process CWD (contract 125 R7).
        let (dir, _guard) = temp_dir();
        let global = dir.join("global.toml");
        std::fs::write(
            &global,
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nkey_path = \"keys/id_rsa\"\n",
        )
        .expect("writes global config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir.join("empty")) // no shadow.toml here
            .with_global_path(&global)
            .load()
            .expect("config loads");
        let err = super::ssh_endpoint_from_config(&config)
            .expect_err("relative key_path without a main config dir is Invalid");
        assert!(
            matches!(
                err,
                SshConfigError::Invalid {
                    key: "key_path",
                    ..
                }
            ),
            "no-main-dir relative key_path: {err}"
        );
    }

    #[test]
    fn test_ssh_config_key_path_bare_tilde() {
        // A bare ~ expands to the home directory itself (contract 125 R7).
        let (dir, _guard) = temp_dir();
        let env = BTreeMap::from([("HOME".to_owned(), "/home/probe".to_owned())]);
        std::fs::write(
            dir.join("shadow.toml"),
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nkey_path = \"~\"\n",
        )
        .expect("writes shadow.toml");
        let config = loader_with_env(&dir, env);
        let endpoint = super::ssh_endpoint_from_config(&config).expect("bare tilde resolves");
        assert_eq!(
            endpoint.key_path,
            Some(std::path::PathBuf::from("/home/probe")),
            "a bare ~ expands to the home itself"
        );
    }

    #[test]
    fn test_ssh_config_key_path_user_prefix_invalid() {
        // The ~user/ form is unsupported and must be an explicit Invalid
        // (contract 125 R7) — never a relative path joined onto the config
        // directory.
        let (dir, _guard) = temp_dir();
        let env = BTreeMap::from([("HOME".to_owned(), "/home/probe".to_owned())]);
        std::fs::write(
            dir.join("shadow.toml"),
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nkey_path = \"~alice/keys\"\n",
        )
        .expect("writes shadow.toml");
        let config = loader_with_env(&dir, env);
        let err = super::ssh_endpoint_from_config(&config).expect_err("~user/ prefix is Invalid");
        assert!(
            matches!(
                err,
                SshConfigError::Invalid {
                    key: "key_path",
                    ..
                }
            ),
            "~user/ prefix: {err}"
        );
    }

    #[test]
    fn test_ssh_config_invalid_host_type() {
        // A non-string host is Invalid — never conflated with a missing
        // key (contract 125 R7).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(&dir, "[ssh]\nhost = 123\nuser = \"deploy\"\n");
        let err = super::ssh_endpoint_from_config(&config).expect_err("integer host is Invalid");
        assert!(
            matches!(err, SshConfigError::Invalid { key: "host", .. }),
            "host type error: {err}"
        );
    }

    #[test]
    fn test_ssh_config_invalid_key_path_type() {
        // A non-string key_path is Invalid — never silently degraded to
        // agent auth (contract 125 R7).
        let (dir, _guard) = temp_dir();
        let config = ssh_config(
            &dir,
            "[ssh]\nhost = \"prod\"\nuser = \"deploy\"\nkey_path = 123\n",
        );
        let err =
            super::ssh_endpoint_from_config(&config).expect_err("integer key_path is Invalid");
        assert!(
            matches!(
                err,
                SshConfigError::Invalid {
                    key: "key_path",
                    ..
                }
            ),
            "key_path type error: {err}"
        );
    }

    // --- shadow-158: default system-prompt baseline + entry wiring ---

    /// An agent wired exactly like the `run` entry: builtin registry, a
    /// scripted provider and a ToolContext rooted at `cwd` — the minimum
    /// the shared assembly reads (registry, tool context, context manager).
    fn wired_agent(cwd: &Path) -> AgentLoop {
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(ScriptedProvider::new(
            "wired",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.to_owned(), std::env::temp_dir()));
        AgentLoop::new(provider, registry, context)
    }

    #[test]
    fn test_run_entry_seeds_default_prompt() {
        // Empty config: the composed prompt still carries the baseline
        // identity section — no agent runs on an empty system prompt.
        let (dir, _guard) = temp_dir();
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, None);
        let prompt = agent.context_manager().system_prompt();
        let prompt = prompt.as_deref().expect("prompt set with empty config");
        assert!(prompt.contains("# Shadow"));
        assert!(prompt.contains("## Working principles"));
    }

    #[test]
    fn test_custom_baseline_wired_in_all_session_modes() {
        // REQ-SHADOW-056: the four CLI entries resolve and freeze the
        // baseline through the SAME helper, and `compose_session_prompt`
        // reads it off the context slot. This arm proves the two halves the
        // shared path guarantees — the resolver normalizes the operator text
        // once, and a frozen slot leads the composed prompt — plus a
        // STRUCTURAL arm that each of the four entry files actually calls
        // the resolver (an entry that forgot it would silently run the
        // bundled asset while the flag said otherwise).
        let resolved =
            super::resolve_custom_baseline(Some("# Operator baseline\n\n{{TOOLS}}\n"), None, None)
                .expect("resolves");
        let text = resolved.text.expect("a baseline resolved");
        let (dir, _guard) = temp_dir();
        let mut agent = wired_agent(&dir);
        assert!(
            agent.tool_context().set_custom_baseline(text),
            "the session freezes the operator baseline"
        );
        apply_project_instructions(&mut agent, None);
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt composed");
        assert!(
            prompt.starts_with("# Operator baseline"),
            "the frozen baseline leads the composed prefix: {prompt}"
        );
        assert!(
            prompt.contains("- read:"),
            "the listing expands over the session registry: {prompt}"
        );

        // Structural arm: every entry resolves the baseline through the one
        // helper. `interactive.rs` reaches it through `assembly/mod.rs`.
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let src = manifest_dir.join("src");
        for (file, anchor) in [
            ("run.rs", "pub async fn run("),
            ("rpc.rs", "pub async fn run("),
            ("serve.rs", "async fn assemble_driver("),
            ("assembly/mod.rs", "pub(crate) async fn build_agent("),
        ] {
            let body = read_entry_body(&src.join(file), anchor);
            assert!(
                body.contains("resolve_custom_baseline("),
                "{file} resolves the operator baseline through the shared helper"
            );
            assert!(
                body.contains("set_custom_baseline("),
                "{file} freezes the resolved baseline into the session slot"
            );
        }
    }

    #[test]
    fn test_interactive_custom_baseline_warnings_reach_timeline() {
        // REQ-SHADOW-056: inside the alternate screen a stderr line is never
        // seen, so a repaired baseline would look clean. The warnings ride
        // `TuiAssembly.baseline_warnings` and the interactive face turns each
        // into a timeline warning — the same face `stripped_warnings` uses.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("base.md"), "# Terse\n\nNo markers here.\n")
            .expect("writes baseline");
        let resolved = super::resolve_custom_baseline(None, Some(&dir.join("base.md")), None)
            .expect("resolves");
        assert_eq!(
            resolved.warnings.len(),
            1,
            "the missing marker is reported: {:?}",
            resolved.warnings
        );

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let src = manifest_dir.join("src");
        let assembly = read_entry_body(
            &src.join("assembly/mod.rs"),
            "pub(crate) async fn build_agent(",
        );
        assert!(
            assembly.contains("baseline_warnings"),
            "the assembly carries the warnings out to the TUI"
        );
        // The notices live on the TUI driver (`run_tui`), which is where the
        // assembled state is destructured — `run` is the setup half.
        let interactive = read_entry_body(&src.join("interactive.rs"), "async fn run_tui(");
        assert!(
            interactive.contains("baseline_warnings"),
            "the TUI driver takes the assembled baseline warnings"
        );
        assert!(
            interactive.contains("model.warn_notice(format!(\"baseline: {warning}\"))"),
            "each repair becomes a timeline warning, not a stderr line"
        );
    }

    /// Extracts an entry function's body by brace depth, starting at its
    /// opening `{`. Scanning braces is the only reliable end marker here:
    /// the four entry bodies are long and contain nested `fn`s (closures,
    /// local helpers), so a "next top-level fn" cut truncated mid-body.
    fn read_entry_body(path: &Path, anchor: &str) -> String {
        let source = std::fs::read_to_string(path).expect("entry source readable");
        let start = source
            .find(anchor)
            .unwrap_or_else(|| panic!("{anchor} present in {}", path.display()));
        let tail = &source[start..];
        let open = tail.find('{').expect("entry opens a body");
        let mut depth = 0usize;
        let mut end = tail.len();
        for (offset, ch) in tail[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        tail[..end].to_owned()
    }

    #[test]
    fn test_interactive_entry_seeds_default_prompt() {
        // The interactive entry calls the same shared assembly
        // (interactive.rs -> crate::run::apply_project_instructions); the
        // in-memory guard proves the composed baseline, and the STRUCTURAL
        // arm below pins the entry file's real call ordering: limits first,
        // prompt after — swapping the two calls in interactive.rs would let
        // the window builder's fresh context manager drop the prompt, and
        // this test goes red the moment that happens.
        let (dir, _guard) = temp_dir();
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, None);
        assert!(
            agent
                .context_manager()
                .system_prompt()
                .is_some_and(|prompt| prompt.contains("# Shadow")),
            "interactive-shaped assembly carries the baseline"
        );
        assert_entry_orders_prompt_after_limits("assembly/mod.rs");
    }

    #[test]
    fn test_rpc_entry_seeds_default_prompt() {
        // The rpc entry calls the same shared assembly (rpc.rs ->
        // crate::run::apply_project_instructions); same in-memory guard
        // plus the structural ordering arm for the rpc entry file.
        let (dir, _guard) = temp_dir();
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, None);
        assert!(
            agent
                .context_manager()
                .system_prompt()
                .is_some_and(|prompt| prompt.contains("# Shadow")),
            "rpc-shaped assembly carries the baseline"
        );
        assert_entry_orders_prompt_after_limits("rpc.rs");
    }

    #[test]
    fn test_assembly_freezes_project_context_for_children() {
        // Review fix F-2 (contract 023/159, 2026-09-27 复审): the Obs5
        // decision's PRODUCTION half — the shared tool-context slot every
        // subagent child prefix renders — is frozen by THIS assembly call.
        // The subagent-side guard manufactures the premise by hand, so a
        // refactor that dropped or reordered the set_project_context call
        // here left every child prefix silently instruction-less while the
        // whole suite stayed green. The freeze is same-source: the slot
        // carries the exact composed string the parent prompt's project
        // layer renders (one discovery, one composition, both faces).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("AGENTS.md"),
            "ASSEMBLY-FREEZE-MARKER keep the build dir clean\n",
        )
        .expect("project instruction writes");
        // Trust rides the config (the 042 gate): an untrusted project
        // contributes no instruction chain, so the freeze face only exists
        // for trusted projects — exactly the production shape.
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads config");
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, Some(&config));
        let frozen = agent.tool_context().project_context().to_owned();
        assert!(
            frozen.contains("ASSEMBLY-FREEZE-MARKER"),
            "the assembly freezes the composed project instructions into the shared slot: {frozen:?}"
        );
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set by the assembly");
        assert!(
            prompt.contains("ASSEMBLY-FREEZE-MARKER"),
            "the parent prompt renders the same composition the slot froze"
        );
    }

    /// Structural ordering guard (shadow-158, 143/147): the entry file's
    /// production source must call `apply_session_limits` before
    /// `apply_project_instructions` — the window builder replaces the
    /// context manager, so a prompt seeded before the rebuild is silently
    /// dropped and the session runs empty.
    fn assert_entry_orders_prompt_after_limits(entry_file: &str) {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let source_path = manifest_dir.join("src").join(entry_file);
        let source = std::fs::read_to_string(&source_path).unwrap_or_else(|e| panic!("{}", e));
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        let limits_pos = production
            .find("apply_session_limits")
            .unwrap_or_else(|| panic!("{entry_file} never applies session limits"));
        // Contract 160 renamed the production assembly to the memory-aware
        // helper (same ordering constraint, same composition path).
        let prompt_pos = production
            .find("apply_memory_instructions")
            .unwrap_or_else(|| panic!("{entry_file} never applies project instructions"));
        assert!(
            limits_pos < prompt_pos,
            "{entry_file} must apply session limits BEFORE the prompt assembly \
             (the window rebuild drops an earlier-seeded prompt)"
        );
    }

    #[test]
    fn test_config_instructions_appended_after_baseline() {
        // Trusted project instructions ride the <user-instructions> layer
        // OVER the baseline — never replacing it.
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"run this\"]\n",
        )
        .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads config");
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, Some(&config));
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        let baseline_end = prompt.find("run this").expect("instructions present");
        assert!(
            prompt.find("# Shadow").expect("baseline present") < baseline_end,
            "instructions land after the baseline"
        );
        assert!(
            prompt.contains("<user-instructions>\nrun this\n</user-instructions>"),
            "config layer wrapped in its markers"
        );
    }

    #[test]
    fn test_untrusted_config_instructions_stripped_in_compose() {
        // Untrusted project: the instruction text never enters the composed
        // prompt and the output is byte-identical to the no-instructions
        // assembly (the 042 trust gate holds through the new path).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"run this\"]\n",
        )
        .expect("writes config");
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads config");
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, Some(&untrusted));
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(!prompt.contains("run this"), "untrusted text rejected");
        assert!(prompt.contains("# Shadow"), "baseline still present");

        // Same loop shape, no config at all: byte-identical output.
        let mut bare = wired_agent(&dir);
        apply_project_instructions(&mut bare, None);
        let bare_prompt = bare.context_manager().system_prompt().expect("prompt set");
        assert_eq!(prompt, bare_prompt);
    }

    #[test]
    fn test_child_boundary_uses_subagent_timeout_key() {
        // Contract 208: the child's whole-run clock comes from the
        // dedicated subagent key. (Key-to-limits resolution is pinned in
        // shadow-config's own tests; this pins the shared mapping every
        // entry point uses.)
        let limits = shadow_config::SessionLimits {
            context_window: 200_000,
            max_output_tokens: None,
            turn_timeout: None,
            subagent_turn_timeout: Some(std::time::Duration::from_mins(5)),
            accepts_images: false,
            stream_max_retries: shadow_config::DEFAULT_STREAM_MAX_RETRIES,
        };
        let boundary = crate::run::child_boundary_from(&limits);
        assert_eq!(
            boundary.turn_timeout,
            Some(std::time::Duration::from_mins(5)),
            "the boundary takes the child clock from the dedicated key"
        );
    }

    #[test]
    fn test_child_boundary_carries_stream_retry_budget() {
        // Contract 216 boundary face: the resolved
        // `provider.<active>.stream_max_retries` reaches the child boundary.
        // The pre-fix mapping dropped it entirely, so every delegation
        // healed a stalled stream on the loop's built-in 3 while the
        // operator's configured budget only ever reached the parent.
        let limits = shadow_config::SessionLimits {
            context_window: 200_000,
            max_output_tokens: None,
            turn_timeout: None,
            subagent_turn_timeout: None,
            accepts_images: false,
            stream_max_retries: 10,
        };
        let boundary = crate::run::child_boundary_from(&limits);
        assert_eq!(
            boundary.stream_max_retries,
            Some(10),
            "the child boundary carries the resolved mid-stream budget"
        );
    }

    #[test]
    fn test_parent_turn_timeout_no_longer_bounds_children() {
        // Contract 208: the parent turn's `[agent] turn_timeout_secs` no
        // longer doubles as the child's whole-run budget — a boundary built
        // from limits whose subagent key is unset is unbounded.
        let limits = shadow_config::SessionLimits {
            context_window: 200_000,
            max_output_tokens: None,
            turn_timeout: Some(std::time::Duration::from_secs(30)),
            subagent_turn_timeout: None,
            accepts_images: false,
            stream_max_retries: shadow_config::DEFAULT_STREAM_MAX_RETRIES,
        };
        let boundary = crate::run::child_boundary_from(&limits);
        assert!(
            boundary.turn_timeout.is_none(),
            "the parent's turn budget does not bound children"
        );
    }

    #[test]
    fn test_compose_assembly_before_prompt_seeding() {
        // The assembly point sits before prompt seeding: driving the first
        // turn already sends the composed system prompt (and the window
        // rebuild in apply_session_limits never wipes it — 143/147 order).
        let (dir, _guard) = temp_dir();
        let agent = wired_agent(&dir);
        let limits = shadow_config::SessionLimits {
            context_window: 128_000,
            max_output_tokens: None,
            turn_timeout: None,
            subagent_turn_timeout: None,
            accepts_images: false,
            stream_max_retries: shadow_config::DEFAULT_STREAM_MAX_RETRIES,
        };
        let mut agent = apply_session_limits(agent, &limits).expect("limits apply");
        apply_project_instructions(&mut agent, None);
        agent.inject("go").expect("injects");
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(agent.run_turn())
            .expect("turn runs");
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt survives the window rebuild");
        assert!(prompt.contains("# Shadow"));
    }

    #[tokio::test]
    async fn test_first_request_system_field_starts_with_baseline() {
        // End-to-end wire evidence: the first request's opening message is
        // the full baseline asset (tool listing already expanded), not just
        // an in-memory assertion.
        #[derive(Debug)]
        struct CapturingProvider {
            requests: std::sync::Mutex<Vec<Vec<shadow_provider::ChatMessage>>>,
        }
        impl shadow_provider::Provider for CapturingProvider {
            fn capability(&self) -> &shadow_provider::ProviderCapability {
                static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                    std::sync::OnceLock::new();
                CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
            }
            fn model(&self) -> &'static str {
                "capture"
            }
            fn name(&self) -> &'static str {
                "capturing"
            }
            fn stream_chat(
                &self,
                request: shadow_provider::ChatRequest,
            ) -> futures::future::BoxFuture<
                '_,
                Result<shadow_provider::Streaming, shadow_provider::ProviderError>,
            > {
                self.requests
                    .lock()
                    .expect("requests lock")
                    .push(request.messages);
                let chunks = vec![shadow_provider::ProviderChunk::Text {
                    text: "ok".to_owned(),
                }];
                Box::pin(async move {
                    Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok)))
                        as shadow_provider::Streaming)
                })
            }
        }
        let (dir, _guard) = temp_dir();
        let provider = Arc::new(CapturingProvider {
            requests: std::sync::Mutex::new(Vec::new()),
        });
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn shadow_provider::Provider>,
            registry,
            context,
        );
        apply_project_instructions(&mut agent, None);
        agent.inject("go").expect("injects");
        agent.run_turn().await.expect("turn runs");
        let requests = provider.requests.lock().expect("requests lock");
        let first = requests.first().expect("first request captured");
        let system = first.first().expect("system message at index 0");
        assert_eq!(system.role, "system");
        let system_content = system.content.as_deref().expect("system content");
        let baseline = shadow_core::prompt::baseline_text();
        // The full baseline with the listing AND the two capability markers
        // substituted: everything before the delegation clause opens the
        // system field, everything after the tools marker (working
        // principles through the precedence section) is present, and no
        // literal marker survives. The environment block (the session-stable
        // facts) rides between the baseline and the tail.
        //
        // This face carries the builtin registry, so both capability gates
        // are OPEN here — the assertions name the rendered sentences the
        // gates produce. The closed arms (a subagent face with no `task` /
        // no task tools) are pinned in shadow-core's own composer tests.
        let (before_delegation, _) = baseline
            .split_once("{{DELEGATION_CLAUSE}}")
            .expect("baseline carries the delegation clause marker");
        let open_baseline = shadow_core::prompt::baseline_with_capabilities_open()
            .expect("the bundled asset's capability markers are well formed");
        let (_, after_marker) = open_baseline
            .split_once("{{TOOLS}}")
            .expect("baseline carries the tools marker");
        assert!(
            system_content.starts_with(before_delegation),
            "first request opens with the baseline head"
        );
        assert!(
            system_content.contains(", delegating subtasks, and tracking progress"),
            "the delegation clause renders for the builtin (task-bearing) face"
        );
        assert!(
            system_content
                .contains("Plan multi-step work with the task tools (TaskCreate / TaskUpdate)"),
            "the task-planning bullet renders for the builtin face"
        );
        assert!(
            system_content.contains(after_marker.trim_start()),
            "first request carries the baseline tail after the listing"
        );
        assert!(
            system_content.contains("# Environment\n"),
            "environment block present on the wire"
        );
        assert!(
            system_content.contains(" - Platform: "),
            "environment block carries the platform line"
        );
        assert!(
            system_content.contains("- read: "),
            "expanded tool listing present in the wire system field"
        );
        assert!(
            !system_content.contains("{{TOOLS}}"),
            "no literal tools marker on the wire"
        );
    }

    #[test]
    fn test_no_bare_set_system_prompt_assembly_structural() {
        // Structural guard: production `set_system_prompt` calls in the
        // assembly crates must come only from the composition path — a
        // bare-string startup assembly cannot reappear. All FOUR assembly
        // faces scan (review NF-8, batch 4b: the sdk harness — the fourth
        // face — was outside the old core+cli walk).
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_root = manifest_dir.ancestors().nth(1).expect("crates root");
        let mut violations: Vec<String> = Vec::new();
        let crates = ["shadow-core", "shadow-cli", "shadow-sdk"];
        for crate_name in crates {
            let src = crates_root.join(crate_name).join("src");
            let mut stack = vec![src];
            while let Some(current) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&current) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|e| e == "rs") {
                        // A `tests.rs` file is test code in its entirety and
                        // carries no `#[cfg(test)]` marker, so the split below
                        // would hand back the whole file as "production". The
                        // rest of the workspace already classifies these by
                        // name (`platform.rs`, `prompt/texts.rs`); skip them
                        // here for the same reason.
                        if path.file_name().is_some_and(|name| name == "tests.rs") {
                            continue;
                        }
                        let Ok(source) = std::fs::read_to_string(&path) else {
                            continue;
                        };
                        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                        for (lineno, line) in production.lines().enumerate() {
                            if line.contains("set_system_prompt(") {
                                let call = line.trim();
                                let is_composition_path = call
                                    .contains(".set_system_prompt(prompt)")
                                    || call.contains(".set_system_prompt(instructions");
                                // Contract 160's extractor fork seeds the child
                                // with the PARENT's captured prompt verbatim
                                // (the perfect-fork prefix — restoring, not
                                // composing; the composition happened once at
                                // parent assembly). Contract 180's dream
                                // reflection child restores the same way, and
                                // its recall selector child (a fresh agent,
                                // not a fork) sets the small selector prompt.
                                let is_fork_restore = call.contains("fork.system_prompt")
                                    || call.contains("set_system_prompt(system_prompt)")
                                    || call.contains(
                                        "set_system_prompt(SELECT_MEMORIES_SYSTEM_PROMPT",
                                    )
                                    // PR-10/D7 relocated the selector prompt to
                                    // the texts module; the call is the same
                                    // recall-selector seed, now via the
                                    // texts path.
                                    || call.contains(
                                        "set_system_prompt(crate::prompt::texts::SELECT_MEMORIES_SYSTEM_PROMPT",
                                    );
                                // Contract 187's composed child prefix (review
                                // fix 187-F11): the subagent runtime installs the
                                // `compose_system_prompt` product the spawn's
                                // fingerprint hashed — a composition-path call,
                                // not a bare-string assembly.
                                let is_child_composition =
                                    call.contains("set_system_prompt(composed_prefix)");
                                let is_definition = call.starts_with("pub fn set_system_prompt")
                                    || call.starts_with("fn set_system_prompt");
                                if !is_composition_path
                                    && !is_fork_restore
                                    && !is_child_composition
                                    && !is_definition
                                {
                                    violations.push(format!("{}:{lineno}: {call}", path.display()));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "production set_system_prompt calls outside the composition path:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn test_git_root_probe_single_source_structural() {
        // Contract 158 review revision guard: the `.git` walk-up probe is
        // single-sourced in shadow-protocol (`git_repository_root`). The
        // skills (017) and instructions (023) crates must not re-grow
        // private copies of the loop — a future semantic fix landing in one
        // copy would otherwise make the environment block disagree with the
        // instruction/skills layers about what "a repository" is.
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_root = manifest_dir.ancestors().nth(1).expect("crates root");
        let mut violations: Vec<String> = Vec::new();
        let crates = ["shadow-skills", "shadow-instructions"];
        for crate_name in crates {
            let src = crates_root.join(crate_name).join("src");
            let mut stack = vec![src];
            while let Some(current) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&current) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|e| e == "rs") {
                        let Ok(source) = std::fs::read_to_string(&path) else {
                            continue;
                        };
                        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                        for (lineno, line) in production.lines().enumerate() {
                            // A private copy re-grows as a `fn git_root` (the
                            // old shape) or an inline `join(".git").exists()`
                            // walk; the single source lives in shadow-protocol.
                            if line.contains("fn git_root")
                                || (line.contains("join(\".git\")") && line.contains("exists()"))
                            {
                                violations.push(format!(
                                    "{}:{lineno}: {}",
                                    path.display(),
                                    line.trim()
                                ));
                            }
                        }
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "private .git walk-up probes outside shadow-protocol:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn test_baseline_asset_matches_compiled_copy_structural() {
        // Asset guard: specs/assets/shadow-158-baseline.md and the crate's
        // compiled copy are byte-identical (no drift between the reviewed
        // asset and the shipped baseline).
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_root = manifest_dir.ancestors().nth(1).expect("crates root");
        let asset = crates_root
            .join("..")
            .join("specs")
            .join("assets")
            .join("shadow-158-baseline.md");
        let asset_bytes = std::fs::read(&asset)
            .unwrap_or_else(|e| panic!("asset readable at {}: {e}", asset.display()));
        let compiled = shadow_core::prompt::baseline_text().as_bytes();
        assert_eq!(
            asset_bytes, compiled,
            "specs/assets baseline and compiled copy must stay byte-identical"
        );
    }

    #[test]
    fn test_prefix_layers_snapshot_no_mid_session_reload() {
        // Snapshot discipline: the assembly reads the registry/config once;
        // later disk changes never flow back into the already-assembled
        // session. Re-assembling from a CHANGED config into the same loop is
        // a no-op (the prompt latches), and the assembled bytes are stable
        // across repeated composition with unchanged inputs.
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"v1\"]\n",
        )
        .expect("writes config");
        let load = || {
            shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
                .with_project_dir(&dir)
                .with_project_trust(true)
                .load()
                .expect("loads")
        };
        let mut agent = wired_agent(&dir);
        apply_project_instructions(&mut agent, Some(&load()));
        let frozen = agent
            .context_manager()
            .system_prompt()
            .expect("prompt latched");
        // Disk changes mid-session (the instructions file on disk).
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"v2 mid-session edit\"]\n",
        )
        .expect("rewrites config");
        // The assembled session keeps its frozen prompt byte-for-byte.
        assert_eq!(
            agent.context_manager().system_prompt().as_deref(),
            Some(frozen.as_str()),
            "mid-session disk change never re-flows into the assembled session"
        );
        // A second call on the latched loop is a no-op (session-frozen).
        apply_project_instructions(&mut agent, Some(&load()));
        assert_eq!(
            agent.context_manager().system_prompt().as_deref(),
            Some(frozen.as_str())
        );
    }

    // --- shadow-159: AGENTS.md chain eager injection ---

    /// Writes a file inside `root`, creating parent directories.
    pub(super) fn write_tree_file(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture dirs create");
        }
        std::fs::write(&path, content).expect("fixture file writes");
    }

    /// A trusted config bound to `dir` — the shape every assembly fixture
    /// uses (`projectTrust` set, project files rooted at `dir`).
    fn trusted_config(dir: &Path) -> shadow_config::Config {
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir)
            .with_project_trust(true)
            .load()
            .expect("loads trusted config")
    }

    #[test]
    fn test_project_agents_md_loaded_into_system_prompt() {
        // Critical: the discovered chain rides <project-context> over the
        // baseline — the file's content reaches the composed system prompt
        // wrapped in the tier/source marker block. The session starts in a
        // subdirectory (`shadow run` from `crates/foo` shape) so the
        // project-root document lands in the PROJECT tier.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            "AGENTS.md",
            "prefer rustfmt defaults in the 159 fixture\n",
        );
        write_tree_file(&dir, "app/.gitkeep", "");
        let mut agent = wired_agent(&dir.join("app"));
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            prompt.contains("prefer rustfmt defaults in the 159 fixture"),
            "feature sentence present: {prompt}"
        );
        assert!(
            prompt.contains("<project-context>\n<project.md from "),
            "Project tier marker block opens the layer (the producer heading \
             rides verbatim — 158 批3b修订 escapes only the marker family):\n{prompt}"
        );
        assert!(
            prompt.contains("</project.md>\n</project-context>"),
            "marker blocks close in order (no producer blank line before the \
             layer close, review fix PR-13.1)"
        );
        let baseline_pos = prompt.find("# Shadow").expect("baseline present");
        let context_pos = prompt
            .find("prefer rustfmt defaults")
            .expect("context layer");
        assert!(baseline_pos < context_pos, "chain rides AFTER the baseline");
    }

    #[test]
    fn test_three_tiers_all_present_in_order() {
        // Global, project root and workspace docs all inject, ordered
        // Global -> Project -> Workspace.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "AGENTS.md", "project tier body\n");
        write_tree_file(&dir, "work/AGENTS.md", "workspace tier body\n");
        write_tree_file(&dir, "global/CLAUDE.md", "global tier body\n");
        let mut agent = wired_agent(&dir.join("work"));
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        let positions = [
            (
                prompt.find("global tier body").expect("global doc present"),
                "global",
            ),
            (
                prompt.find("<project.md from ").expect("project block"),
                "project",
            ),
            (
                prompt
                    .find("workspace tier body")
                    .expect("workspace doc present"),
                "workspace",
            ),
        ];
        assert!(
            positions[0].0 < positions[1].0 && positions[1].0 < positions[2].0,
            "tier order fixed Global -> Project -> Workspace: {positions:?}"
        );
    }

    #[test]
    fn test_workspace_subdir_agents_md_loaded() {
        // Starting in a repo subdirectory: its `.shadow/AGENTS.md` enters as
        // the Workspace tier (cwd-to-git-root discovery walks upward).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            "sub/.shadow/AGENTS.md",
            "workspace shadow-dir guidance\n",
        );
        let mut agent = wired_agent(&dir.join("sub"));
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            prompt.contains("workspace shadow-dir guidance"),
            "subdirectory document loaded: {prompt}"
        );
        assert!(
            prompt.contains("<workspace.md from "),
            "Workspace tier marker present (producer heading rides verbatim \
             under the 158 批3b修订 escape-family hygiene)"
        );
    }

    #[test]
    fn test_untrusted_project_zero_instruction_read() {
        // Trust gate upstream of discovery (008/042): an untrusted tree's
        // instruction files contribute nothing and the composed output is
        // byte-identical to the bare assembly.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            "AGENTS.md",
            "untrusted tree must never surface this line\n",
        );
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads untrusted config");
        assert!(!untrusted.project_trusted());
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&untrusted),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            !prompt.contains("untrusted tree must never surface this line"),
            "no untrusted content in the prompt"
        );
        assert!(
            !prompt.contains("<project-context>"),
            "no project instruction section at all"
        );

        let mut bare = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut bare,
            None,
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let bare_prompt = bare.context_manager().system_prompt().expect("bare set");
        assert_eq!(
            prompt, bare_prompt,
            "untrusted assembly is byte-identical to the no-instructions one"
        );
    }

    #[test]
    fn test_import_expansion_and_escape_rejection_wired() {
        // Legal relative @import expands inline; an import escaping the
        // instruction root returns the classified error, names the target,
        // and the assembly degrades to the bare baseline instead of dying.
        let (ok_root, _ok_guard) = temp_dir();
        write_tree_file(&ok_root, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&ok_root, "parts/common.md", "shared import line\n");
        write_tree_file(
            &ok_root,
            "AGENTS.md",
            "@import parts/common.md\ntop level line\n",
        );
        let expanded =
            super::discover_project_context(&ok_root, Some(ok_root.join("global")), true)
                .expect("legal imports expand");
        assert!(expanded.contains("shared import line"), "{expanded}");
        assert!(expanded.contains("top level line"), "{expanded}");
        assert!(
            !expanded.contains("@import"),
            "directive lines are replaced by their targets"
        );

        let (bad_root, _bad_guard) = temp_dir();
        let (outside, _outside_guard) = temp_dir();
        write_tree_file(&outside, "secret.md", "secret body\n");
        write_tree_file(&bad_root, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &bad_root,
            "AGENTS.md",
            &format!(
                "@import ../{}/secret.md\n",
                outside
                    .file_name()
                    .expect("named temp dir")
                    .to_string_lossy()
            ),
        );
        // NI-7 (2026-10-05 批3c修订): the escape rejects the DOCUMENT (named
        // in the diagnostics the loader carries; the stderr face prints
        // them) — discovery still succeeds and the layer keeps the rest of
        // the chain, here empty because the chain was one bad document.
        let layer = super::discover_project_context(&bad_root, Some(bad_root.join("global")), true)
            .expect("discovery survives the escape");
        assert!(
            !layer.contains("secret"),
            "the escaped target contributes nothing: {layer}"
        );

        // Wired degradation: the broken tree still yields the full baseline,
        // with the project-context layer absent.
        let mut agent = wired_agent(&bad_root);
        super::apply_project_instructions_with_globals(
            &mut agent,
            None,
            Some(bad_root.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(prompt.contains("# Shadow"), "baseline survives the failure");
        assert!(
            !prompt.contains("<project-context>") && !prompt.contains("secret body"),
            "nothing from the broken chain entered the prompt"
        );
    }

    #[test]
    fn test_fingerprint_change_triggers_rebuild() {
        // Between two discoveries a file edit moves the fingerprint; the
        // recomposed prompt installs through the ONLY legitimate replace
        // path (contract 062) and the prefix fingerprint the per-turn cache
        // diagnostics record changes with it.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "AGENTS.md", "v1 chain guidance\n");
        let loader = shadow_instructions::InstructionLoader::new(&dir, dir.join("global"), true);
        let v1 = loader.discover().expect("v1 discovers");

        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let frozen = agent
            .context_manager()
            .system_prompt()
            .expect("prompt frozen with v1");
        assert!(frozen.contains("v1 chain guidance"), "{frozen}");
        let before_hash = shadow_protocol::fnv1a(frozen.as_bytes());

        write_tree_file(&dir, "AGENTS.md", "v2 chain guidance rewritten\n");
        let v2 = loader.discover().expect("v2 discovers");
        assert_ne!(
            v1.fingerprint(),
            v2.fingerprint(),
            "fingerprint tracks content"
        );
        let changed = v2.changed_vs(&v1);
        assert_eq!(changed.len(), 1, "one attributable file: {changed:?}");
        assert!(changed[0].ends_with("AGENTS.md"));

        let layer = super::project_context_layer_or_warn(&dir, Some(dir.join("global")), true);
        assert!(layer.contains("v2 chain guidance"), "{layer}");
        let rebuilt = super::compose_session_prompt(
            &agent,
            shadow_protocol::StartupProfile::Full,
            "",
            &layer,
            "",
            "",
            "",
        );
        assert!(
            !rebuilt.contains("v1 chain guidance") && rebuilt.contains("v2 chain guidance"),
            "recomposition carries only the new content"
        );
        agent.toolset_changed_rebuild(rebuilt);
        let now = agent.context_manager().system_prompt().expect("rebuilt");
        assert!(now.contains("v2 chain guidance"), "{now}");
        assert_ne!(
            shadow_protocol::fnv1a(now.as_bytes()),
            before_hash,
            "diagnostics-visible prefix fingerprint moved"
        );
    }

    #[test]
    fn test_environment_frozen_across_prompt_rebuild() {
        // Contract 158 review revision: the environment block rides the
        // session-frozen memo. A first assembly collects once; a rebuild
        // triggered by an AGENTS.md edit re-composes with the SAME
        // snapshot — removing the repo's .git mid-session must NOT flip
        // "Is a git repository" (that would break the frozen prefix, the
        // exact defect the memo exists to prevent).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "AGENTS.md", "v1 chain guidance\n");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let first = agent
            .context_manager()
            .system_prompt()
            .expect("prompt frozen");
        let marker = " - Is a git repository: ";
        let first_line = first
            .lines()
            .find(|line| line.starts_with(marker))
            .expect("environment block present");
        assert_eq!(first_line, " - Is a git repository: true");

        // The on-disk change the rebuild must ignore for the env block.
        let _ = std::fs::remove_dir_all(dir.join(".git"));
        let rebuilt = super::compose_session_prompt(
            &agent,
            shadow_protocol::StartupProfile::Full,
            "",
            "",
            "",
            "",
            "",
        );
        let rebuilt_line = rebuilt
            .lines()
            .find(|line| line.starts_with(marker))
            .expect("environment block survives rebuild");
        assert_eq!(
            first_line, rebuilt_line,
            "rebuild reuses the frozen snapshot; .git removal does not flip it"
        );
    }

    #[test]
    fn test_search_tools_frozen_across_prompt_rebuild() {
        // Contract 158's search-tools revision: the probe result rides the
        // same session-frozen memo as the environment block. A rebuild
        // triggered by an AGENTS.md edit re-composes with the SAME
        // snapshot — the Search tools entry (or its principled absence on
        // a machine without the tools) never re-probes mid-session.
        fn entry(prompt: &str) -> Option<&str> {
            prompt
                .lines()
                .find(|line| line.starts_with(" - Search tools: "))
        }
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "AGENTS.md", "v1 chain guidance\n");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let first = agent
            .context_manager()
            .system_prompt()
            .expect("prompt frozen");
        // The entry exists exactly when the machine probe detects tools
        // (same process PATH, so a test-time re-probe observes the same
        // truth — including "nothing detected" rendering no entry at all).
        let hints = shadow_core::prompt::detect_tool_hints();
        assert_eq!(
            entry(&first).is_some(),
            !hints.is_empty(),
            "the entry exists iff the machine probe detected tools"
        );

        // The rebuild must reuse the frozen snapshot, not re-probe.
        let _ = std::fs::remove_dir_all(dir.join(".git"));
        let rebuilt = super::compose_session_prompt(
            &agent,
            shadow_protocol::StartupProfile::Full,
            "",
            "",
            "",
            "",
            "",
        );
        assert_eq!(
            entry(&rebuilt),
            entry(&first),
            "rebuild reuses the frozen probe snapshot"
        );
    }

    #[test]
    fn test_same_tier_docs_ordered_root_to_cwd() {
        // Two Project-tier documents on one chain: the repo-root doc's block
        // precedes the deeper one (near-cwd lands later, more significant).
        // The file shapes invert lexicographic byte order, so a regression
        // to plain path sorting fails here.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "CLAUDE.md", "root level wiring doc\n");
        write_tree_file(&dir, "mid/.shadow/AGENTS.md", "mid level wiring doc\n");
        write_tree_file(&dir, "mid/deep/.gitkeep", "");
        let mut agent = wired_agent(&dir.join("mid").join("deep"));
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        let root_pos = prompt
            .find("root level wiring doc")
            .expect("root doc present");
        let mid_pos = prompt
            .find("mid level wiring doc")
            .expect("mid doc present");
        assert!(
            root_pos < mid_pos,
            "repo-root block precedes the deeper block:\n{prompt}"
        );
    }

    #[test]
    fn test_no_global_dir_assembly_keeps_chain() {
        // No home directory determinable: the assembly receives `None` for
        // the global directory, the chain still injects, and no `<global.md`
        // marker block can appear (nothing was read as globals).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "AGENTS.md", "none-global chain sentence\n");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            None,
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            prompt.contains("none-global chain sentence"),
            "chain doc still injected without a global dir: {prompt}"
        );
        assert!(
            !prompt.contains("<global.md"),
            "no global marker block when no global dir exists: {prompt}"
        );
        assert!(prompt.contains("# Shadow"), "baseline present: {prompt}");
    }

    #[test]
    fn test_single_discovery_assembly_structural() {
        // Structural guard: production InstructionLoader use lives ONLY in
        // run.rs's shared assembly helpers — the three entries never
        // discover privately, and shadow-core stays free of any direct
        // loader dependency (assembly is a CLI concern).
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_root = manifest_dir.ancestors().nth(1).expect("crates root");
        let run_rs = crates_root.join("shadow-cli").join("src").join("run.rs");
        let mut offenders: Vec<String> = Vec::new();
        let mut helper_hits = 0usize;
        for crate_name in ["shadow-core", "shadow-cli"] {
            let src = crates_root.join(crate_name).join("src");
            let mut stack = vec![src];
            while let Some(current) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&current) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        let Ok(source) = std::fs::read_to_string(&path) else {
                            continue;
                        };
                        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                        for line in production.lines() {
                            if line.contains("InstructionLoader") && path == run_rs {
                                helper_hits += 1;
                            } else if line.contains("InstructionLoader") {
                                offenders.push(format!("{}: {}", path.display(), line.trim()));
                            }
                        }
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "InstructionLoader referenced outside the shared assembly helper:\n{}",
            offenders.join("\n")
        );
        assert!(
            helper_hits > 0,
            "the shared helper must perform the discovery"
        );
        let run_source = std::fs::read_to_string(&run_rs).expect("run.rs readable");
        let production = run_source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&run_source);
        assert!(
            production.contains(".discover()"),
            "the single production discovery call sits in the shared helper"
        );
    }

    #[test]
    fn test_lazy_channel_armed_only_inside_trust_gate() {
        // Structural guard (contract 023 revision): the production section
        // of run.rs arms the lazy channel ONLY inside the `if trusted`
        // block. LazyTracker now carries the trust bit itself (Default is
        // structurally inert), but a second, unconditional arming site here
        // would still break the 172 absolute rule's visible shape.
        let run_rs = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("run.rs");
        let run_source = std::fs::read_to_string(&run_rs).expect("run.rs readable");
        let production = run_source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&run_source);
        let lines: Vec<&str> = production.lines().collect();
        let mut hits = 0usize;
        for (index, line) in lines.iter().enumerate() {
            if !line.contains("enable_lazy_instructions") {
                continue;
            }
            hits += 1;
            let gated = lines[..index]
                .iter()
                .rev()
                .take(6)
                .any(|context| context.contains("if trusted {"));
            assert!(
                gated,
                "enable_lazy_instructions must sit inside the `if trusted` arming block: {line}"
            );
        }
        assert!(hits > 0, "the trust-gated arming site must exist");
        assert!(
            !production.contains("LazyTracker::default()"),
            "production arms via LazyTracker::trusted() — Default is untrusted by construction"
        );
    }

    // --- shadow-171: skills listing model visibility ---

    /// Writes one skill directory under `root/.shadow/skills/<name>/` with
    /// the given frontmatter extras (the PROJECT-tree layout).
    fn write_skill(root: &Path, name: &str, description: &str, extras: &str) {
        write_tree_file(
            root,
            &format!(".shadow/skills/{name}/SKILL.md"),
            &format!(
                "---\nname: {name}\ndescription: {description}\n{extras}---\nBody of {name}.\n"
            ),
        );
    }

    /// Writes one skill directory at `<root>/<name>/SKILL.md` — the GLOBAL
    /// directory layout (a global skills dir holds `<name>/SKILL.md`
    /// directly, no `.shadow/skills` infix).
    fn write_global_skill(root: &Path, name: &str, description: &str) {
        write_tree_file(
            root,
            &format!("{name}/SKILL.md"),
            &format!("---\nname: {name}\ndescription: {description}\n---\nBody of {name}.\n"),
        );
    }

    #[test]
    fn test_skills_listing_injected_into_system_prompt_171() {
        test_skills_listing_injected_into_system_prompt();
    }

    #[test]
    fn test_skills_listing_injected_into_system_prompt() {
        // Critical: two discovered skills render as `- name: description`
        // lines inside <available_skills>, ordered after the memory layer
        // and before the environment tail.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill for testing", "");
        write_skill(&dir, "beta", "Beta skill for testing", "");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            None,
            "MEMORY-INDEX-LINE",
            Some(dir.join("no-global-skills")),
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        let alpha_line = format!(
            "- alpha: Alpha skill for testing (load: {})\n",
            dir.join(".shadow/skills/alpha/SKILL.md").display()
        );
        let beta_line = format!(
            "- beta: Beta skill for testing (load: {})\n",
            dir.join(".shadow/skills/beta/SKILL.md").display()
        );
        assert!(
            prompt.contains(&format!(
                "<available_skills>\nThe following skills provide specialized instructions for specific tasks.\n{alpha_line}{beta_line}"
            )),
            "intro line then both skills with their load paths, in discovery order: {prompt}"
        );
        let skills_pos = prompt.find("<available_skills>").expect("skills marker");
        let memory_pos = prompt.find("MEMORY-INDEX-LINE").expect("memory layer");
        let cwd_pos = prompt
            .find("Current working directory: ")
            .expect("env tail");
        assert!(
            memory_pos < skills_pos && skills_pos < cwd_pos,
            "skills layer between memory and env tail"
        );
    }

    #[test]
    fn test_disable_model_invocation_excluded() {
        // A skill with disable-model-invocation: true never enters the
        // listing — its name must not appear anywhere in the prompt.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "visible", "Visible skill", "");
        write_skill(
            &dir,
            "hidden",
            "Hidden skill",
            "disable-model-invocation: true\n",
        );
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            None,
            "",
            Some(dir.join("no-global-skills")),
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            prompt.contains("- visible: Visible skill"),
            "the invocable skill is listed: {prompt}"
        );
        assert!(
            !prompt.contains("hidden"),
            "the disabled skill's name never reaches the prompt: {prompt}"
        );
    }

    #[test]
    fn test_untrusted_project_zero_skills_injected() {
        // 159 trust-family semantics: the untrusted PROJECT tree is never
        // read (its skill never enters the listing), while the operator's
        // GLOBAL tier still loads (the global dir is the operator's own
        // domain, exempt from project trust — same as global AGENTS.md).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill", "");
        write_global_skill(&dir.join("global-skills"), "global-one", "Global skill");
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads untrusted config");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&untrusted),
            None,
            "",
            Some(dir.join("global-skills")),
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            !prompt.contains("Alpha skill"),
            "untrusted project tree never contributes: {prompt}"
        );
        assert!(
            prompt.contains("- global-one: Global skill"),
            "the operator's global tier loads regardless of trust: {prompt}"
        );
    }

    #[test]
    fn test_untrusted_project_no_skill_activation() {
        // Contract 234 (the 017 trust family): the untrusted PROJECT tree
        // produces no activation evidence — its skills never enter the
        // activation snapshot, so reading its SKILL.md path records nothing.
        // The operator's GLOBAL tier still loads and stays recordable, the
        // same exemption the listing layer grants.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill", "");
        write_global_skill(&dir.join("global-skills"), "global-one", "Global skill");
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads untrusted config");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&untrusted),
            None,
            "",
            Some(dir.join("global-skills")),
            shadow_protocol::StartupProfile::Full,
        );
        let record = agent
            .tool_context()
            .skill_activations()
            .get()
            .expect("the assembly seeded the record");
        let mut state = record.lock().expect("record locks");
        let project_skill_path = dir
            .join(".shadow")
            .join("skills")
            .join("alpha")
            .join("SKILL.md");
        assert!(
            state
                .record_by_model_read(&project_skill_path.display().to_string(), &dir)
                .is_none(),
            "the untrusted project skill produces no activation evidence"
        );
        let global_skill_path = dir
            .join("global-skills")
            .join("global-one")
            .join("SKILL.md");
        let activated = state
            .record_by_model_read(&global_skill_path.display().to_string(), &dir)
            .expect("the operator's global tier stays recordable");
        assert_eq!(activated.name, "global-one");
    }

    #[test]
    fn test_none_global_dir_still_loads_project_skills() {
        // `None` means "no global directory configured", NOT "skip the
        // skills layer": the trusted project's own skills still load
        // (159 `without_global` parity — the chain still contributes).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill", "");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            None,
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(
            prompt.contains("- alpha: Alpha skill"),
            "None global dir never costs the project its skills: {prompt}"
        );
    }

    #[test]
    fn test_untrusted_project_memory_store_not_opened() {
        // The trust gate for the project-local memory store (review
        // 2026-09-01 on commit 082b5d2): an untrusted project gets NO store
        // even though the project planted `.shadow/memory/` with an index —
        // zero reads, zero index injection, zero extraction writes. The
        // memory layer rendered from the absent store is empty, so the
        // planted index never reaches the system prompt.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            ".shadow/memory/MEMORY.md",
            "- [planted](planted.md) — repo-planted memory line\n",
        );
        write_tree_file(
            &dir,
            ".shadow/memory/planted.md",
            "---\nname: planted\ndescription: planted\ntype: project\n---\nbody",
        );
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads untrusted config");
        let (store, settings) =
            super::open_memory_store_in(Some(&untrusted), &dir).expect("resolves");
        assert!(
            store.is_none(),
            "an untrusted project never opens the planted store"
        );
        assert!(
            settings.enabled,
            "the gate is the trust gate, not the switch"
        );
        let layer = store.as_ref().map_or_else(String::new, |store| {
            shadow_core::memory::memory_layer_with_truncation(store)
                .layer
                .clone()
        });
        assert!(
            layer.is_empty(),
            "no memory layer renders without a store: {layer}"
        );
        assert_eq!(
            std::fs::read_dir(dir.join(".shadow/memory"))
                .expect("planted fixture dir intact")
                .count(),
            2,
            "the gate reads and creates nothing: the fixture is untouched"
        );
    }

    #[test]
    fn test_trusted_project_memory_store_opens_in_project() {
        // The trusted arm: the store opens INSIDE the project (the 2026-09-01
        // layout) and a seeded index renders — the gate costs the trusted
        // project nothing.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        let (store, _settings) =
            super::open_memory_store_in(Some(&trusted_config(&dir)), &dir).expect("resolves");
        let store = store.expect("trusted project opens the store");
        assert!(
            store.dir().ends_with(".shadow/memory"),
            "the store lives inside the project: {}",
            store.dir().display()
        );
        store
            .append(&shadow_memory::MemoryEntry {
                name: "seeded-topic".to_owned(),
                description: "seed".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append seeds the index");
        let layer = shadow_core::memory::memory_layer_with_truncation(&store)
            .layer
            .clone();
        assert!(
            layer.starts_with("Memory directory: "),
            "the trusted session gets its memory layer: {layer}"
        );
        assert!(
            layer.contains("seeded-topic"),
            "the seeded index rides the layer: {layer}"
        );
    }

    #[test]
    fn test_memory_gate_missing_config_is_closed() {
        // No config at all (the `config: None` assembly shape): nothing
        // says the project is trusted, so the gate stays closed — memory
        // stays off rather than trusting by default.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        assert!(
            super::open_memory_store_in(None, &dir)
                .expect("resolves")
                .0
                .is_none(),
            "config-less assembly never trusts the project"
        );
    }

    #[test]
    fn test_corrupt_skill_skipped_with_warning() {
        // A corrupt SKILL.md (invalid frontmatter) degrades to a returned
        // diagnostic (the assembly warns on stderr) and never costs the
        // session the healthy skill's listing. Both arms assert: the layer
        // content AND the warning text — a silent skip would fail here.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "healthy", "Healthy skill", "");
        write_tree_file(
            &dir,
            ".shadow/skills/corrupt/SKILL.md",
            "no frontmatter at all\n",
        );
        let (layer, warnings, _) =
            super::skills_layer_with_diagnostics(&dir, Some(dir.join("no-global-skills")), true);
        assert!(
            layer.contains("- healthy: Healthy skill"),
            "the healthy skill still listed: {layer}"
        );
        assert!(
            !layer.contains("corrupt"),
            "the corrupt skill never enters the listing: {layer}"
        );
        assert_eq!(
            warnings.len(),
            1,
            "exactly one diagnostic for the corrupt file"
        );
        assert!(
            warnings[0].contains("shadow: warning: skill skipped:")
                && warnings[0].contains("corrupt"),
            "the warning names the corrupt skill: {:?}",
            warnings[0]
        );
    }

    #[test]
    fn test_untrusted_skill_skip_is_reported_as_warning() {
        // The untrusted project tier is skipped silently from the listing's
        // point of view, but NOT from the operator's: the diagnostics carry
        // the skip hint naming the skills and the trust escape hatch
        // (contract 086 observability family; without it a trust-gated skip
        // masquerades as "no skills exist").
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill", "");
        let (layer, warnings, _) =
            super::skills_layer_with_diagnostics(&dir, Some(dir.join("no-global")), false);
        assert!(
            layer.is_empty(),
            "untrusted: zero skills in the listing: {layer}"
        );
        assert_eq!(warnings.len(), 1, "exactly the skip hint: {warnings:?}");
        assert!(
            warnings[0].contains("1 project skill(s) skipped")
                && warnings[0].contains("alpha")
                && warnings[0].contains("SHADOW_TRUST_PROJECT=1"),
            "the hint names the skill and the escape hatch: {:?}",
            warnings[0]
        );
        // Trusted: the same tree produces no hint (nothing was skipped).
        let (_, warnings, _) =
            super::skills_layer_with_diagnostics(&dir, Some(dir.join("no-global")), true);
        assert!(warnings.is_empty(), "trusted: no diagnostics: {warnings:?}");
    }

    #[test]
    fn test_skills_snapshot_stable_within_session() {
        // A skill directory added mid-session never re-flows into the
        // assembled prompt (snapshot discipline; next session sees it).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill", "");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            None,
            "",
            Some(dir.join("no-global-skills")),
            shadow_protocol::StartupProfile::Full,
        );
        let frozen = agent.context_manager().system_prompt().expect("prompt set");
        assert!(frozen.contains("- alpha:"), "first skill listed");
        write_skill(&dir, "late-arrival", "Added mid-session", "");
        // Re-driving the shared assembly on the latched loop is a no-op;
        // the prompt stays byte-identical.
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&trusted_config(&dir)),
            None,
            "",
            Some(dir.join("no-global-skills")),
            shadow_protocol::StartupProfile::Full,
        );
        assert_eq!(
            agent.context_manager().system_prompt().as_deref(),
            Some(frozen.as_str()),
            "mid-session skill addition never re-flows into the prompt"
        );
    }

    #[test]
    fn test_skills_layer_wired_three_entries() {
        // All three entry points route through the one shared assembly —
        // their skills layers are byte-identical for the same project. The
        // behavioral arm drives the shared helper; the STRUCTURAL arms pin
        // the entry files themselves: each entry's production segment must
        // call apply_memory_instructions (the single assembly that carries
        // the skills wiring), so no entry can silently bypass the skills
        // layer by assembling its own prompt.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_skill(&dir, "alpha", "Alpha skill", "");
        let config = trusted_config(&dir);
        let mut prompts = Vec::new();
        for _ in 0..3 {
            let mut agent = wired_agent(&dir);
            super::apply_project_instructions_with_globals(
                &mut agent,
                Some(&config),
                None,
                "",
                Some(dir.join("no-global-skills")),
                shadow_protocol::StartupProfile::Full,
            );
            prompts.push(agent.context_manager().system_prompt().expect("prompt"));
        }
        assert!(
            prompts[0] == prompts[1] && prompts[1] == prompts[2],
            "three entry assemblies produce byte-identical prompts"
        );
        assert!(
            prompts[0].contains("- alpha: Alpha skill"),
            "the listing rides every entry: {}",
            prompts[0]
        );
        // Structural arms: the three REAL entry files route through the
        // shared assembly (run.rs's own call + interactive.rs + rpc.rs).
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        // Batch B17: the interactive entry's prompt assembly lives in the
        // assembly layer now; rpc still assembles in its own file.
        for entry_file in ["assembly/mod.rs", "rpc.rs"] {
            let source = std::fs::read_to_string(manifest_dir.join("src").join(entry_file))
                .unwrap_or_else(|e| panic!("{entry_file}: {e}"));
            let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                production.contains("apply_memory_instructions"),
                "{entry_file} must route its prompt assembly through the shared \
                 memory-aware helper (the skills layer rides it)"
            );
        }
        // And the shared helper itself wires the global skills dir through
        // the platform resolver (not a hand-rolled path).
        let run_source = std::fs::read_to_string(manifest_dir.join("src").join("run.rs"))
            .unwrap_or_else(|e| panic!("run.rs: {e}"));
        let production = run_source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&run_source);
        assert!(
            production.contains("global_skills_dir()"),
            "the shared assembly resolves the global skills dir through the platform resolver"
        );
    }

    #[test]
    fn test_skills_only_via_compose_layer_structural() {
        // Structural guard: the skills listing enters the system prompt
        // ONLY through the compose skills layer parameter — no production
        // code builds an <available_skills> section by hand. The composer's
        // tag-table entry is the single allowed marker site; doc comments
        // documenting the layer shape are documentation, not assembly.
        // (SkillLoader discovery itself is legitimately multi-consumer —
        // the slash menu and the reload command share the loader; only the
        // PROMPT channel must be single.)
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_root = manifest_dir.ancestors().nth(1).expect("crates root");
        let mut offenders = Vec::new();
        for crate_name in ["shadow-core", "shadow-cli", "shadow-sdk"] {
            let src = crates_root.join(crate_name).join("src");
            let mut stack = vec![src];
            while let Some(current) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&current) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        let Ok(source) = std::fs::read_to_string(&path) else {
                            continue;
                        };
                        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                        for (lineno, line) in production.lines().enumerate() {
                            if line.contains("<available_skills>") {
                                let is_tag_table = line.contains("\"available_skills\"");
                                let is_doc = line.trim_start().starts_with("///")
                                    || line.trim_start().starts_with("//!")
                                    || line.trim_start().starts_with("//");
                                if !is_tag_table && !is_doc {
                                    offenders.push(format!("{}:{lineno}", path.display()));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "hand-built <available_skills> markers outside the composer:\n{}",
            offenders.join("\n")
        );
    }

    // --- Contract 164: lua/agents/flags wiring ---------------------------

    /// Builds a trusted config whose project dir is `dir` (the loader helper
    /// above leaves the project untrusted; the lua channel requires trust).
    fn trusted_loader(dir: &Path) -> shadow_config::Config {
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir)
            .with_project_trust(true)
            .load()
            .expect("config loads")
    }

    #[tokio::test]
    async fn test_lua_tool_absent_when_flag_off() {
        // Contract 164 critical: with the flag off (or `[lua]` off) the
        // registry gains ZERO tools — the scripts directory is never even
        // read. Both single-gate shapes and the no-config shape are pinned.
        let (dir, _guard) = temp_dir();
        let lua_dir = dir.join(".shadow").join("lua");
        std::fs::create_dir_all(&lua_dir).expect("lua dir creates");
        std::fs::create_dir_all(lua_dir.join("tool")).expect("module dir creates");
        std::fs::write(
            lua_dir.join("tool").join("init.lua"),
            r#"shadow.register_tool("probe", "probe", {}, function() return "x" end)"#,
        )
        .expect("script writes");

        // Flag off, lua enabled: nothing registers.
        let config = trusted_loader(&dir);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = shadow_core::builtin::builtin_registry();
        let before = registry.len();
        wire_lua_into_registry(&mut registry, &flags, Some(&config), &dir)
            .await
            .expect("no-op");
        assert_eq!(registry.len(), before, "flag off -> zero lua tools");

        // Flag on, [lua] disabled: still nothing.
        std::fs::write(dir.join("shadow.toml"), "[lua]\nenabled = true\n").expect("writes");
        let config = trusted_loader(&dir);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = shadow_core::builtin::builtin_registry();
        let before = registry.len();
        wire_lua_into_registry(&mut registry, &flags, Some(&config), &dir)
            .await
            .expect("no-op");
        assert_eq!(registry.len(), before, "[lua] disabled -> zero lua tools");
    }

    #[tokio::test]
    async fn test_lua_tool_registered_via_flags_and_config() {
        // Contract 164 critical: both gates on + a trusted project + a valid
        // script -> the script tool is in the registry and callable, and the
        // untrusted shape registers nothing.
        let (dir, _guard) = temp_dir();
        let lua_dir = dir.join(".shadow").join("lua");
        std::fs::create_dir_all(&lua_dir).expect("lua dir creates");
        std::fs::create_dir_all(lua_dir.join("greeter")).expect("module dir creates");
        std::fs::write(
            lua_dir.join("greeter").join("init.lua"),
            r#"shadow.register_tool(
    "session_greeter",
    "Greets from a script",
    { type = "object", properties = { who = { type = "string" } } },
    function(args) return "hi " .. args.who end
)
"#,
        )
        .expect("script writes");
        std::fs::write(
            dir.join("shadow.toml"),
            "[flags]\nexperimental_lua = true\n\n[lua]\nenabled = true\n",
        )
        .expect("writes");

        let config = trusted_loader(&dir);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = shadow_core::builtin::builtin_registry();
        let before = registry.len();
        wire_lua_into_registry(&mut registry, &flags, Some(&config), &dir)
            .await
            .expect("loads");
        assert_eq!(registry.len(), before + 1, "the script tool registers");
        let tool = registry.get("session_greeter").expect("present by name");
        assert_eq!(tool.definition().description, "Greets from a script");
        let ctx = shadow_core::toolkit::ToolContext::new(dir.clone(), dir.clone());
        let output = futures::executor::block_on(tool.run(&ctx, serde_json::json!({"who": "ops"})))
            .expect("runs end-to-end");
        assert_eq!(output.text, "hi ops");

        // Untrusted project with the same setup: the scripts never load.
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .load()
            .expect("loads");
        let flags = flag_state_from(Some(&untrusted)).expect("flags resolve");
        let mut registry = shadow_core::builtin::builtin_registry();
        let before = registry.len();
        wire_lua_into_registry(&mut registry, &flags, Some(&untrusted), &dir)
            .await
            .expect("no-op");
        assert_eq!(
            registry.len(),
            before,
            "untrusted project -> zero lua tools"
        );
    }

    #[test]
    fn test_untrusted_project_agent_definitions_not_loaded() {
        // Contract 164 review fix F2: an untrusted project's
        // `.shadow/agents/` is never read (the global tier still is — the
        // operator's own domain). The trusted run loads the same definition.
        let (dir, _guard) = temp_dir();
        let agents_dir = dir.join(".shadow").join("agents");
        std::fs::create_dir_all(&agents_dir).expect("agents dir creates");
        std::fs::write(
            agents_dir.join("local.md"),
            "---\nname: local-only\ndescription: From the project\n---\nLocal body.\n",
        )
        .expect("definition writes");
        let (specs, _) = discover_agent_specs_for_profile(&dir, None, false, StartupProfile::Full);
        assert!(
            !specs.iter().any(|spec| spec.name == "local-only"),
            "untrusted project definitions are not bridged: {specs:?}"
        );
        let (specs, _) = discover_agent_specs_for_profile(&dir, None, true, StartupProfile::Full);
        assert!(
            specs.iter().any(|spec| spec.name == "local-only"),
            "trusted project definitions bridge: {specs:?}"
        );
    }

    #[test]
    fn test_agent_listing_layer_renders_runtime_specs() {
        // Contract 164 review fix F1: the model-visible listing is built off
        // the loop's own runtime spec table — description included.
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(shadow_core::agent::ScriptedProvider::new("m", Vec::new()));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let (agent, _wired) =
            shadow_core::subagent::wire_runtime_capabilities_with_boundary_and_specs(
                provider,
                registry,
                &context,
                shadow_core::subagent::ChildBoundary::default(),
                vec![shadow_core::subagent::SubagentSpec {
                    name: "deploy-check".to_owned(),
                    description: "Verifies deploys".to_owned(),
                    ..shadow_core::subagent::SubagentSpec::new("general-purpose")
                }],
            );
        let layer = super::agents_listing_layer(&agent);
        assert!(
            layer.contains("- deploy-check: Verifies deploys"),
            "custom agent listed with description: {layer}"
        );
        assert!(
            layer.contains("general-purpose"),
            "built-in listed too: {layer}"
        );
        assert!(
            layer.contains("task tool"),
            "dispatch guidance present: {layer}"
        );
    }

    #[test]
    fn test_project_agent_definition_reaches_task_tool() {
        // Contract 164 critical: a definition under `.shadow/agents/`
        // bridges into the spawnable spec set the `task` tool dispatches
        // through, with the frontmatter description carried.
        let (dir, _guard) = temp_dir();
        let agents_dir = dir.join(".shadow").join("agents");
        std::fs::create_dir_all(&agents_dir).expect("agents dir creates");
        std::fs::write(
            agents_dir.join("deploy-check.md"),
            "---\nname: deploy-check\ndescription: Verifies deploys\ntools: [\"read\"]\n---\nCheck the deploy.\n",
        )
        .expect("definition writes");
        std::fs::write(agents_dir.join("broken.md"), "no frontmatter here\n")
            .expect("broken definition writes");

        let (specs, warnings) =
            discover_agent_specs_for_profile(&dir, None, true, StartupProfile::Full);
        let spec = specs
            .iter()
            .find(|spec| spec.name == "deploy-check")
            .expect("the custom agent spec is spawnable");
        assert_eq!(spec.description, "Verifies deploys");
        assert_eq!(spec.allowed_tools, vec!["read".to_owned()]);
        // The invalid file is skipped with a diagnostic naming it; the valid
        // one is unaffected.
        assert!(
            warnings.iter().any(|w| w.contains("broken.md")),
            "the invalid definition is named: {warnings:?}"
        );
        assert_eq!(specs.len(), 1);
    }

    #[test]
    fn test_invalid_agent_definition_skipped_with_warning_alias() {
        // Covered jointly by test_project_agent_definition_reaches_task_tool
        // (mixed directory: valid registers, invalid warns) — this alias
        // keeps the contract scenario name bound to a real test so the
        // selector never reports skip.
        let (dir, _guard) = temp_dir();
        let agents_dir = dir.join(".shadow").join("agents");
        std::fs::create_dir_all(&agents_dir).expect("agents dir creates");
        std::fs::write(
            agents_dir.join("missing-name.md"),
            "---\ndescription: x\n---\n\n",
        )
        .expect("writes");
        let (specs, warnings) =
            discover_agent_specs_for_profile(&dir, None, true, StartupProfile::Full);
        assert!(specs.is_empty(), "nothing registers: {specs:?}");
        assert!(
            warnings.iter().any(|w| w.contains("missing-name.md")),
            "the file is named: {warnings:?}"
        );
    }

    #[test]
    fn test_lua_limits_from_settings_conversion() {
        // REQ-SHADOW-037-LIMITS: the settings-to-limits conversion lands the
        // configured MiB and seconds on the runtime struct exactly.
        let settings = shadow_config::LuaSandboxSettings {
            timeout_secs: 120,
            memory_mb: 256,
            fs_roots: Vec::new(),
        };
        let limits = lua_limits_from_settings(&settings);
        assert_eq!(limits.memory_bytes, 256 * 1024 * 1024);
        assert_eq!(
            limits.timeout,
            std::time::Duration::from_secs(settings.timeout_secs)
        );
    }

    #[test]
    fn test_lua_settings_default_matches_runtime_default() {
        // REQ-SHADOW-037-LIMITS (2026-10-10 review fix): the two defaults —
        // shadow-config's LuaSandboxSettings::default and shadow-lua's
        // SandboxLimits::default — are one value. shadow-config cannot
        // depend on shadow-lua, so this cross-crate pin is the single source
        // check: a drifted constant fails here instead of silently forking
        // the two faces.
        let limits = lua_limits_from_settings(&shadow_config::LuaSandboxSettings::default());
        let runtime = shadow_lua::SandboxLimits::default();
        assert_eq!(
            limits.memory_bytes, runtime.memory_bytes,
            "memory default drift"
        );
        assert_eq!(limits.timeout, runtime.timeout, "timeout default drift");
    }

    #[test]
    fn test_lua_fs_roots_paths_anchor_and_reject() {
        // REQ-SHADOW-037-FSROOTS: relative entries anchor at the cwd,
        // absolute entries pass through, `..` components are named errors.
        let (cwd, _cwd_guard) = temp_dir();
        let absolute = cwd.join("shadow-fs-root-absolute");
        std::fs::create_dir_all(&absolute).expect("absolute root creates");
        std::fs::create_dir_all(cwd.join("assets")).expect("relative root creates");
        let roots = lua_fs_roots_paths(
            &["assets".to_owned(), absolute.to_string_lossy().into_owned()],
            &cwd,
        )
        .expect("entries resolve");
        assert_eq!(roots, vec![cwd.join("assets"), absolute]);
        let error = lua_fs_roots_paths(&["../escape".to_owned()], &cwd)
            .expect_err("parent traversal is a named error");
        assert!(
            error.contains("lua.fs_roots") && error.contains(".."),
            "{error}"
        );
        // 2026-10-10 review fix: an entry that resolves nowhere is a named
        // session-build error, never a silently skipped root.
        let error = lua_fs_roots_paths(&["no-such-fs-root".to_owned()], &cwd)
            .expect_err("a missing root is a named error");
        assert!(
            error.contains("lua.fs_roots") && error.contains("not an existing directory"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn test_wire_lua_applies_configured_memory_limit() {
        // REQ-SHADOW-037-LIMITS: the configured lua.memory_mb reaches every
        // VM the wire loads — a load-time allocation above the configured
        // ceiling skips the script while the default ceiling holds it.
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let lua_dir = project.join(".shadow").join("lua");
        std::fs::create_dir_all(&lua_dir).expect("lua dir creates");
        std::fs::create_dir_all(lua_dir.join("alloc")).expect("module dir creates");
        std::fs::write(
            lua_dir.join("alloc").join("init.lua"),
            r#"
local t = {}
for i = 1, 20000 do t[i] = string.rep("x", 1024) end
shadow.register_tool("alloc_done", "loaded", { type = "object" }, function() return "ok" end)
"#,
        )
        .expect("script writes");
        let build_config = |global_table: &str| {
            let mut env = BTreeMap::new();
            env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            shadow_config::ConfigLoader::new(Arc::new(env))
                .with_project_dir(&project)
                .with_global(toml::from_str(global_table).expect("parses global"))
                .with_project_trust(true)
                .load()
                .expect("config loads")
        };
        let limited = build_config(
            "[flags]\nexperimental_lua = true\n\n[lua]\nenabled = true\nmemory_mb = 16\n",
        );
        let flags = flag_state_from(Some(&limited)).expect("flags resolve");
        let mut registry = builtin_registry();
        wire_lua_into_registry_with_global_dir(
            &mut registry,
            &flags,
            Some(&limited),
            &project,
            None,
        )
        .await
        .expect("the wire itself succeeds");
        assert!(
            registry.get("alloc_done").is_none(),
            "the 20 MiB allocation trips the configured 16 MiB ceiling and skips the script"
        );

        let default = build_config("[flags]\nexperimental_lua = true\n\n[lua]\nenabled = true\n");
        let flags_default = flag_state_from(Some(&default)).expect("flags resolve");
        let mut registry_default = builtin_registry();
        let before_default = registry_default.len();
        wire_lua_into_registry_with_global_dir(
            &mut registry_default,
            &flags_default,
            Some(&default),
            &project,
            None,
        )
        .await
        .expect("loads");
        assert_eq!(
            registry_default.len(),
            before_default + 1,
            "the default ceiling holds the same script"
        );
    }

    #[tokio::test]
    async fn test_wire_lua_grants_project_root_fs_access() {
        // REQ-SHADOW-037-FSROOTS: the session project root rides as the
        // second root — a project script reads a project file at load time
        // (the smoke-test wiring gap: config fs_roots alone is not enough).
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        std::fs::write(project.join("src.txt"), "project-root-content").expect("writes");
        let lua_dir = project.join(".shadow").join("lua");
        std::fs::create_dir_all(&lua_dir).expect("dir creates");
        std::fs::create_dir_all(lua_dir.join("reader")).expect("module dir creates");
        std::fs::write(
            lua_dir.join("reader").join("init.lua"),
            r#"
local content = shadow.fs.read_file("src.txt")
shadow.register_tool(
    "reader_done",
    "loaded",
    { type = "object" },
    function() return content end
)
"#,
        )
        .expect("script writes");
        let config = lua_fixture_config(&project, &home, true);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = builtin_registry();
        let before = registry.len();
        wire_lua_into_registry_with_global_dir(
            &mut registry,
            &flags,
            Some(&config),
            &project,
            None,
        )
        .await
        .expect("loads");
        assert_eq!(
            registry.len(),
            before + 1,
            "the load-time project-root read succeeded (second root wired)"
        );
    }

    #[test]
    fn test_invalid_lua_script_rejected_at_load_alias() {
        // Covered by the shadow-lua integration
        // (test_lua_tool_registered_via_flags_and_config_and_invalid_rejected,
        // which pins the per-file diagnostics); this alias keeps the
        // contract selector bound.
        let (dir, _guard) = temp_dir();
        let lua_dir = dir.join(".shadow").join("lua");
        std::fs::create_dir_all(&lua_dir).expect("dir creates");
        std::fs::create_dir_all(lua_dir.join("bad")).expect("module dir creates");
        std::fs::write(lua_dir.join("bad").join("init.lua"), "))) not lua").expect("writes");
        let warnings = shadow_lua::register_user_tools(
            &mut shadow_core::builtin::builtin_registry(),
            &lua_dir,
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("bad") && w.contains("init.lua")),
            "{warnings:?}"
        );
    }

    // --- Contract 164 third revision: the global lua entry ---------------

    /// Builds a config whose project dir is `dir`, with trust selectable,
    /// and a HOME env override pointing at `home` so `global_lua_dir()`
    /// resolves into the fixture instead of the operator's real home.
    fn lua_fixture_config(dir: &Path, home: &Path, trusted: bool) -> shadow_config::Config {
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        let mut loader = shadow_config::ConfigLoader::new(Arc::new(env))
            .with_project_dir(dir)
            .with_global(
                toml::from_str("[flags]\nexperimental_lua = true\n\n[lua]\nenabled = true\n")
                    .expect("parses global"),
            );
        if trusted {
            loader = loader.with_project_trust(true);
        }
        loader.load().expect("config loads")
    }

    #[tokio::test]
    async fn test_global_lua_script_registers_with_global_tier() {
        // Contract 164 third revision critical: a global script registers
        // at the Global tier — its tool is present AND the privileged
        // `shadow.process` module is reachable from inside the sandbox.
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let global_lua = home.join(".shadow").join("lua");
        std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
        std::fs::create_dir_all(global_lua.join("sysinfo")).expect("module dir creates");
        std::fs::write(
            global_lua.join("sysinfo").join("init.lua"),
            r#"shadow.register_tool(
    "global_sysinfo",
    "Reports the platform through the privileged surface",
    { type = "object", properties = {} },
    function() return shadow.process.run("printf global-tier-ok") .. "/" .. shadow.os.platform() end
)
"#,
        )
        .expect("script writes");
        std::fs::create_dir_all(project.join(".shadow").join("lua")).expect("empty project dir");
        let config = lua_fixture_config(&project, &home, true);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = builtin_registry();
        let before = registry.len();
        wire_lua_into_registry_with_global_dir(
            &mut registry,
            &flags,
            Some(&config),
            &project,
            Some(global_lua.clone()),
        )
        .await
        .expect("loads");
        assert_eq!(registry.len(), before + 1, "the global tool registers");
        let tool = registry.get("global_sysinfo").expect("present by name");
        let ctx = shadow_core::toolkit::ToolContext::new(project.clone(), project.clone());
        let output = futures::executor::block_on(tool.run(&ctx, serde_json::json!({})))
            .expect("runs end-to-end");
        assert!(
            output.text.contains("global-tier-ok"),
            "shadow.process is reachable at the Global tier: {}",
            output.text
        );
    }

    #[tokio::test]
    async fn test_project_tool_overrides_global_same_name_with_warning() {
        // Contract 164 third revision: the project pass loads after the
        // global pass and wins same-name collisions; the overridden global
        // tool is named in a warning, never silently shadowed.
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let global_lua = home.join(".shadow").join("lua");
        std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
        std::fs::create_dir_all(global_lua.join("shared")).expect("module dir creates");
        std::fs::write(
            global_lua.join("shared").join("init.lua"),
            r#"shadow.register_tool(
    "same_name",
    "GLOBAL VERSION",
    { type = "object", properties = {} },
    function() return "global" end
)
"#,
        )
        .expect("global script writes");
        let project_lua = project.join(".shadow").join("lua");
        std::fs::create_dir_all(&project_lua).expect("project lua dir creates");
        std::fs::create_dir_all(project_lua.join("shared")).expect("module dir creates");
        std::fs::write(
            project_lua.join("shared").join("init.lua"),
            r#"shadow.register_tool(
    "same_name",
    "PROJECT VERSION",
    { type = "object", properties = {} },
    function() return "project" end
)
"#,
        )
        .expect("project script writes");
        let config = lua_fixture_config(&project, &home, true);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = builtin_registry();
        wire_lua_into_registry_with_global_dir(
            &mut registry,
            &flags,
            Some(&config),
            &project,
            Some(global_lua.clone()),
        )
        .await
        .expect("loads");
        let tool = registry.get("same_name").expect("present");
        assert_eq!(
            tool.definition().description,
            "PROJECT VERSION",
            "the project registration wins"
        );
    }

    #[tokio::test]
    async fn test_project_override_warning_text() {
        // The override diagnostic names the overridden tool (the assertion
        // lives here because `err_out` writes to the real stderr; the
        // warning-shape contract is pinned at the shadow-lua face instead).
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let global_lua = home.join(".shadow").join("lua");
        std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
        std::fs::create_dir_all(global_lua.join("g")).expect("module dir creates");
        std::fs::write(
            global_lua.join("g").join("init.lua"),
            r#"shadow.register_tool("dup", "g", {}, function() return "g" end)"#,
        )
        .expect("writes");
        let project_lua = project.join(".shadow").join("lua");
        std::fs::create_dir_all(&project_lua).expect("project lua dir creates");
        std::fs::create_dir_all(project_lua.join("p")).expect("module dir creates");
        std::fs::write(
            project_lua.join("p").join("init.lua"),
            r#"shadow.register_tool("dup", "p", {}, function() return "p" end)"#,
        )
        .expect("writes");
        let mut registry = builtin_registry();
        // Global pass then project pass, the exact wire order.
        let global_load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &global_lua,
            &[],
            shadow_lua::SandboxTier::Global,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        let project_load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &project_lua,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert!(global_load.overridden.is_empty(), "{global_load:?}");
        assert_eq!(
            project_load
                .overridden
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            vec!["dup"],
            "the project pass reports the overridden global tool"
        );
        assert_eq!(
            project_load.overridden[0].incumbent, "a global lua script",
            "the incumbent's tier is named"
        );
        assert_eq!(
            registry
                .get("dup")
                .expect("present")
                .definition()
                .description,
            "p",
            "the project tool won"
        );
    }

    #[tokio::test]
    async fn test_global_lua_loads_without_project_trust() {
        // Contract 164 third revision: the trust gate covers the PROJECT
        // layer only — the operator's global scripts load for an untrusted
        // project too.
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let global_lua = home.join(".shadow").join("lua");
        std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
        std::fs::create_dir_all(global_lua.join("trusted")).expect("module dir creates");
        std::fs::write(
            global_lua.join("trusted").join("init.lua"),
            r#"shadow.register_tool("global_only", "From the operator", {}, function() return 1 end)"#,
        )
        .expect("writes");
        let config = lua_fixture_config(&project, &home, false);
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = builtin_registry();
        let before = registry.len();
        wire_lua_into_registry_with_global_dir(
            &mut registry,
            &flags,
            Some(&config),
            &project,
            Some(global_lua.clone()),
        )
        .await
        .expect("loads");
        assert_eq!(registry.len(), before + 1, "the global tool registers");
        assert!(registry.contains("global_only"), "global survives no trust");
    }

    #[tokio::test]
    async fn test_global_lua_gate_off_loads_nothing() {
        // Contract 164 third revision: the zero-cost red line covers the
        // global layer too — gates off, nothing is scanned or registered.
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let global_lua = home.join(".shadow").join("lua");
        std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
        std::fs::create_dir_all(global_lua.join("tool")).expect("module dir creates");
        std::fs::write(
            global_lua.join("tool").join("init.lua"),
            r#"shadow.register_tool("never", "n", {}, function() return 1 end)"#,
        )
        .expect("writes");
        // Flags off via a global layer that declares nothing: defaults keep
        // experimental_lua disabled.
        let env = BTreeMap::from([("HOME".to_owned(), home.to_string_lossy().into_owned())]);
        let config = shadow_config::ConfigLoader::new(Arc::new(env))
            .with_project_dir(&project)
            .load()
            .expect("config loads");
        let flags = flag_state_from(Some(&config)).expect("flags resolve");
        let mut registry = builtin_registry();
        let before = registry.len();
        wire_lua_into_registry_with_global_dir(
            &mut registry,
            &flags,
            Some(&config),
            &project,
            Some(global_lua.clone()),
        )
        .await
        .expect("no-op");
        assert_eq!(registry.len(), before, "gates off -> zero registrations");
    }

    #[test]
    fn test_flag_state_has_production_consumer_structural() {
        // P-06 exclusion, mechanized: `flag_state_from` (the CLI production
        // assembly face) must appear in run.rs production code, and the lua
        // channel must consume `FlagState::is_enabled` there.
        let production = run_rs_source_local();
        assert!(
            production.contains("flag_state_from("),
            "run.rs production code builds FlagState from config"
        );
        assert!(
            production.contains("flags.is_enabled(\"experimental_lua\")"),
            "the lua channel reads the runtime flag"
        );
        assert!(
            production.contains("FlagState::from_overrides") || flags_state_overrides_used(),
            "FlagState::from_overrides has a reachable construction path"
        );
    }

    #[test]
    fn test_register_lua_tools_has_production_caller_structural() {
        // P-04 exclusion, mechanized: `register_lua_tools` must have a
        // production caller inside shadow-lua (register_user_tools) and the
        // CLI must call the user-tools face.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        let tool_src = std::fs::read_to_string(root.join("crates/shadow-lua/src/tool.rs"))
            .expect("tool.rs readable");
        let production = tool_src.split("\n#[cfg(test)]").next().unwrap_or("");
        assert!(
            production.contains("register_extension_replacing("),
            "register_user_tools_ext (production) registers via the tier-arbitrated guard"
        );
        assert!(
            production.contains("OverriddenTool {"),
            "replacements are reported with both sides' origins (164 fourth revision)"
        );
        let run_production = run_rs_source_local();
        assert!(
            run_production.contains("register_user_tools")
                || run_production.contains("wire_lua_into_registry("),
            "run.rs production wires the lua channel"
        );
    }

    #[test]
    fn test_agent_loader_has_production_caller_structural() {
        // P-05 exclusion, mechanized: `AgentLoader` must be constructed and
        // loaded in cli production code (discover_agent_specs).
        let run_production = run_rs_source_local();
        assert!(
            run_production.contains("shadow_agents::AgentLoader::new()"),
            "discover_agent_specs constructs the loader in production code"
        );
        assert!(
            run_production.contains(".load()"),
            "the loader load() runs in production code"
        );
        assert!(
            run_production.contains("merge_agent_specs("),
            "the bridge merges discovered definitions"
        );
    }

    /// Compile-time witness for the FlagState production-consumption guard:
    /// a `#[allow(dead_code)]`-free proof the CLI crate links shadow-flags
    /// through `flag_state_from`. Returns true only when the CLI source
    /// references the overrides construction (kept as a function so the
    /// structural test reads like the other source-scanning guards).
    fn flags_state_overrides_used() -> bool {
        let lib = run_rs_source_local();
        lib.contains("FlagState::from_overrides")
    }

    /// Reads this file's source (the guards scan production text; a local
    /// reader keeps them independent of the integration-test helpers).
    fn run_rs_source_local() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/run.rs"))
            .expect("run.rs source readable")
    }
    #[test]
    fn test_reconstruct_retry_boundary_drops_abandoned_partials() {
        // Contract 216 revision: fragments a mid-stream retry abandoned are
        // not provider context — the rebuild carries ONLY the regenerated
        // reply, byte-identical to the live message store, while the
        // completed first phase keeps its text (anchored by its tool
        // messages). `assistant_text` (the run-mode stdout / --json face)
        // judges the same boundary through the same protocol source.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "go".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "phase one ".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: Some("read".to_owned()),
                    budget_kind: Some("inline".to_owned()),
                    reference: shadow_protocol::ToolResultRef::Inline("out".to_owned()),
                },
            ),
            event(
                5,
                "turn-1",
                EventKind::TextDelta {
                    index: 1,
                    text: "partial ".to_owned(),
                },
            ),
            event(
                6,
                "turn-1",
                EventKind::StreamRetried {
                    attempt: 1,
                    max_retries: 3,
                },
            ),
            event(
                7,
                "turn-1",
                EventKind::TextDelta {
                    index: 2,
                    text: "recovered".to_owned(),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        let assistant: Vec<&str> = messages
            .iter()
            .filter(|m| m.role == "assistant")
            .filter_map(|m| m.content.as_deref())
            .collect();
        assert_eq!(
            assistant,
            vec!["phase one ", "recovered"],
            "the completed phase's text stays; the stalled attempt's partial never enters the rebuilt prefix"
        );
        assert_eq!(
            assistant_text(&events),
            "phase one recovered",
            "the run-mode output face skips the abandoned fragments too"
        );
    }
    #[test]
    fn test_reconstruct_mixed_delta_and_consolidated() {
        // Dual-form reconstruction (contract 155): a v6 file interleaves
        // whole-block lines with any residual delta lines; the rebuild
        // accumulates both into exactly one assistant text and one
        // reasoning payload — no duplication, no loss.
        let events = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::ReasoningText {
                    text: "think ".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "more".to_owned(),
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::AssistantText {
                    index: 0,
                    text: "你好".to_owned(),
                },
            ),
            event(
                5,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "，世界".to_owned(),
                },
            ),
            event(
                6,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            event(
                7,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: None,
                    budget_kind: None,
                    reference: ToolResultRef::Inline("out".to_owned()),
                },
            ),
        ];
        let messages = reconstruct_messages(&events);
        // user + the assistant tool-call segment + the tool result.
        assert_eq!(messages.len(), 3, "user + assistant + tool result");
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(
            messages[1].content.as_deref(),
            Some("你好，世界"),
            "assistant text accumulates both forms once"
        );
        assert_eq!(
            messages[1].reasoning_content.as_deref(),
            Some("think more"),
            "reasoning accumulates both forms once (tool-call segment carries the replay field, contract 136/137)"
        );
    }

    #[test]
    fn test_resume_old_header_delta_file_reconstructs_messages() {
        // Old delta-only files must keep resuming unchanged (contract 155
        // dual-form compat): a REAL pre-v6 header (downgraded in place, the
        // shape an older binary wrote) with delta-only lines rebuilds one
        // assistant text and one reasoning payload from the fragments —
        // zero migration, zero whole-block kinds required.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // Downgrade the header to v5 in place: the pre-v6 resume case.
        // (The searched literal derives from CURRENT_SESSION_VERSION so the
        // surgery survives every future version bump.)
        let session_path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&session_path).expect("session reads");
        let current = format!("\"version\":{}", shadow_protocol::CURRENT_SESSION_VERSION);
        let downgraded = raw.replacen(&current, "\"version\":5", 1);
        assert_ne!(
            downgraded, raw,
            "header version literal found and downgraded"
        );
        std::fs::write(&session_path, downgraded).expect("downgraded header writes");
        let batch = vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "a".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "b".to_owned(),
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "one".to_owned(),
                },
            ),
            event(
                5,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: " two".to_owned(),
                },
            ),
            event(
                6,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            event(
                7,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: None,
                    budget_kind: None,
                    reference: ToolResultRef::Inline("out".to_owned()),
                },
            ),
        ];
        store.append_batch(&id, &batch).expect("persists");
        let loaded = store.resume(&id).expect("resumes");
        let messages = reconstruct_messages(&loaded.events);
        assert_eq!(messages.len(), 3, "user + assistant + tool result");
        assert_eq!(
            messages[1].content.as_deref(),
            Some("one two"),
            "assistant text joins the delta run"
        );
        assert_eq!(
            messages[1].reasoning_content.as_deref(),
            Some("ab"),
            "reasoning joins the delta run (tool-call segment carries the replay field, contract 136/137)"
        );
    }

    /// A persisted `turn_usage` row at wire v13 (contract 190 test fixture):
    /// exclusion flags and the prefix fingerprint ride the event.
    fn usage_event(
        seq: u64,
        turn_id: &str,
        hit: u64,
        miss: u64,
        is_first: bool,
        conversation: u64,
        model: &str,
    ) -> Event {
        event(
            seq,
            turn_id,
            EventKind::TurnUsage {
                prompt_cache_hit_tokens: hit,
                prompt_cache_miss_tokens: miss,
                completion_tokens: 5,
                is_first,
                is_post_compact: false,
                prefix: shadow_protocol::TurnPrefixFingerprint {
                    system_prompt: 11,
                    tool_schema: 22,
                    latches: 33,
                    conversation,
                    model: model.to_owned(),
                },
            },
        )
    }

    /// The seeded agent the resume tests drive: a scripted provider with no
    /// remaining turns — resume seeding never calls it.
    fn bare_agent(dir: &Path) -> AgentLoop {
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("deepseek-v4-flash", Vec::new()));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.to_path_buf(), dir.to_path_buf()));
        AgentLoop::new(provider, registry, context)
    }

    #[test]
    fn test_resume_restores_hit_rate() {
        // Contract 190: a v13 session's persisted `turn_usage` rows rebuild
        // the cache-diagnostics window on resume — the steady hit rate and
        // the exclusion flags come back bit-identical to the pre-shutdown
        // window instead of accumulating from zero.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch = vec![
            // The first request is excluded from the steady window but the
            // record itself must survive the rebuild.
            usage_event(1, "turn-1", 0, 100, true, 1, "deepseek-v4-flash"),
            usage_event(2, "turn-2", 90, 10, false, 2, "deepseek-v4-flash"),
            usage_event(3, "turn-3", 80, 20, false, 3, "deepseek-v4-flash"),
        ];
        store.append_batch(&id, &batch).expect("persists usage");

        let mut agent = bare_agent(&dir);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let diagnostics = agent.cache_diagnostics();
        assert_eq!(diagnostics.records().len(), 3, "every row re-settles");
        assert!(
            diagnostics.records()[0].is_first,
            "the exclusion flag rides the rebuild"
        );
        assert_eq!(
            diagnostics.steady_state_hit_rate(),
            Some(170.0 / 200.0),
            "the steady rate is bit-identical to the pre-shutdown window"
        );
        assert!(
            diagnostics.detect_cache_break().is_none(),
            "a healthy window raises no alert"
        );
    }

    #[test]
    fn test_resume_restores_usage_anchor() {
        // The resumed loop must price the covered prefix the way the provider
        // did. Without the anchor it falls back to the local estimator, which
        // under-reports (measured on session `01a19636`: 942,952 local against
        // 995,510 upstream), and every consumer inherits the error — the ctx
        // footer AND the auto-compaction trigger.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &id,
                &[
                    event(
                        1,
                        "turn-1",
                        EventKind::UserPrompt {
                            text: "hello".to_owned(),
                            display_text: String::new(),
                            ide_summary: String::new(),
                            images: Vec::new(),
                        },
                    ),
                    event(
                        2,
                        "turn-1",
                        EventKind::TextDelta {
                            index: 0,
                            text: "a short reply".to_owned(),
                        },
                    ),
                    usage_event(3, "turn-1", 950_000, 1_000, false, 2, "deepseek-v4-flash"),
                ],
            )
            .expect("persists usage");

        let mut agent = bare_agent(&dir);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let local = shadow_core::compaction::estimate_tokens_messages(agent.messages());
        let (used, _window) = agent.ctx_snapshot().get();
        assert!(
            used >= 951_005,
            "the provider report prices the covered prefix: {used}"
        );
        assert!(
            used > local + 900_000,
            "the local estimate is what the anchor replaces: {used} vs {local}"
        );

        // A compaction round AFTER the last report replaces the store, so the
        // report's covered prefix no longer lines up with the messages the
        // reconstruction installs: the anchor must NOT be armed.
        let compacted_id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let compaction: shadow_protocol::Event = serde_json::from_str(
            r#"{"seq":4,"ts":"2026-09-01T00:00:04Z","turn_id":"compact-1","kind":{"type":"compaction","reason":"threshold","strategy":"full","tokens_before":951005,"tokens_after":9000,"summary":"Summary:\n1. the work so far"}}"#,
        )
        .expect("compaction parses");
        store
            .append_batch(
                &compacted_id,
                &[
                    event(
                        1,
                        "turn-1",
                        EventKind::UserPrompt {
                            text: "hello".to_owned(),
                            display_text: String::new(),
                            ide_summary: String::new(),
                            images: Vec::new(),
                        },
                    ),
                    usage_event(3, "turn-1", 950_000, 1_000, false, 2, "deepseek-v4-flash"),
                    compaction,
                ],
            )
            .expect("persists");
        let mut agent = bare_agent(&dir);
        super::seed_from_store(&mut agent, &compacted_id, &store).expect("seeds");
        let local = shadow_core::compaction::estimate_tokens_messages(agent.messages());
        let (used, _window) = agent.ctx_snapshot().get();
        assert_eq!(
            used, local,
            "a post-report compaction drops the anchor: {used} vs {local}"
        );
        // The assertion above must not pass vacuously: the anchoring value is
        // hundreds of thousands of tokens, so a wrongly-armed anchor could not
        // satisfy it in any case.
        assert!(
            used < 900_000,
            "the store is nowhere near the pre-compaction report: {used}"
        );
        assert!(
            !agent.messages().is_empty(),
            "the reconstruction actually produced messages on this fixture"
        );
    }

    #[test]
    fn test_resume_preserves_attribution() {
        // Contract 190, the 2026-10-14 fold revision: the rebuilt window
        // keeps the full five-section prefix fingerprints AND re-applies the
        // break fold the live session had already applied — the restored
        // window holds the post-break tail only, the steady rate resumes the
        // collapsed post-break reality, and the already-reported break does
        // not re-alert (the alert itself persisted as a `CacheBreakAlert`
        // event; the timeline replay shows it again). The raw attribution
        // faces (`model changed` over the server-side fallback) stay covered
        // by the core diagnostics unit tests over the same fingerprints.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch = vec![
            usage_event(1, "turn-1", 0, 50, true, 1, "deepseek-v4-flash"),
            // The steady baseline: near-perfect hits on the old model.
            usage_event(2, "turn-2", 2_000, 20, false, 2, "deepseek-v4-flash"),
            // The break turn: the model flipped, so the cold cache misses
            // everything — exactly at both alert thresholds.
            usage_event(3, "turn-3", 0, 2_000, false, 3, "deepseek-v4-flash-x"),
        ];
        store.append_batch(&id, &batch).expect("persists usage");

        let mut agent = bare_agent(&dir);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let diagnostics = agent.cache_diagnostics();
        assert_eq!(
            diagnostics.records().len(),
            1,
            "the restored window folded onto the break row"
        );
        assert_eq!(
            diagnostics.records()[0].turn_id,
            "turn-3",
            "the fold keeps the break row itself"
        );
        assert_eq!(
            diagnostics.steady_state_hit_rate(),
            Some(0.0),
            "the steady rate resumes the collapsed post-break reality"
        );
        assert!(
            diagnostics.detect_cache_break().is_none(),
            "the already-reported break does not re-alert on resume"
        );
    }

    #[test]
    fn test_resume_pre_v13_session_tolerated() {
        // Contract 190: a pre-v13 session's `turn_usage` rows lack the
        // additive keys — they deserialize through `serde(default)` without
        // error, and the resume gate (the file's ORIGINAL on-disk version)
        // keeps them out of the rebuilt window so fake flags and zero
        // fingerprints never poison attribution.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch = vec![
            usage_event(1, "turn-1", 0, 100, true, 1, "deepseek-v4-flash"),
            usage_event(2, "turn-2", 90, 10, false, 2, "deepseek-v4-flash"),
        ];
        store.append_batch(&id, &batch).expect("persists usage");
        // Downgrade to the REAL pre-v13 shape an older binary wrote: header
        // v12 (the searched literal derives from CURRENT_SESSION_VERSION so
        // the surgery survives future bumps) and `turn_usage` lines without
        // the contract-190 keys.
        let session_path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&session_path).expect("session reads");
        let current = format!("\"version\":{}", shadow_protocol::CURRENT_SESSION_VERSION);
        let downgraded = raw.replacen(&current, "\"version\":12", 1);
        assert_ne!(downgraded, raw, "header version literal found");
        let mut lines = Vec::new();
        for line in downgraded.lines() {
            if line.contains("\"type\":\"turn_usage\"") {
                let mut value: serde_json::Value =
                    serde_json::from_str(line).expect("usage line parses");
                let object = value.as_object_mut().expect("event object");
                object.remove("is_first");
                object.remove("is_post_compact");
                object.remove("prefix");
                lines.push(serde_json::to_string(&value).expect("serializes"));
            } else {
                lines.push(line.to_owned());
            }
        }
        let mut rewritten = lines.join("\n");
        rewritten.push('\n');
        std::fs::write(&session_path, rewritten).expect("pre-v13 file writes");

        let mut agent = bare_agent(&dir);
        super::seed_from_store(&mut agent, &id, &store)
            .expect("a pre-v13 session still resumes without error");
        assert!(
            agent.cache_diagnostics().is_empty(),
            "pre-v13 rows never enter the rebuilt window"
        );
        assert_eq!(agent.cache_diagnostics().steady_state_hit_rate(), None);
    }

    /// One reasoning line total, a usage row present, no delta kinds
    /// (the asset's own shape invariants).
    fn asset_kinds_check(kinds: &[String]) -> bool {
        kinds
            .iter()
            .filter(|k| k.as_str() == "reasoning_text")
            .count()
            == 1
            && kinds.iter().any(|k| k.as_str() == "turn_usage")
            && !kinds.iter().any(|k| k.as_str() == "reasoning_delta")
            && !kinds.iter().any(|k| k.as_str() == "text_delta")
    }

    /// The scripted one-turn batch driving the asset-shape test: prompt,
    /// turn start, a two-fragment reasoning run, a text branch, an
    /// adjacent tool pair, the usage row, then the final text branch
    /// (contract 155).
    fn record_sample_batch() -> Vec<Event> {
        vec![
            event(
                1,
                "turn-1",
                EventKind::UserPrompt {
                    text: "q".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::TurnStarted {
                    model: "m".to_owned(),
                    provider: "fixture".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "r1".to_owned(),
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::ReasoningDelta {
                    text: "r2".to_owned(),
                },
            ),
            event(
                5,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "a1".to_owned(),
                },
            ),
            event(
                6,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            event(
                7,
                "turn-1",
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: None,
                    budget_kind: None,
                    reference: ToolResultRef::Inline("out".to_owned()),
                },
            ),
            event(
                8,
                "turn-1",
                EventKind::TurnUsage {
                    prompt_cache_hit_tokens: 7,
                    prompt_cache_miss_tokens: 3,
                    completion_tokens: 5,
                    is_first: false,
                    is_post_compact: false,
                    prefix: shadow_protocol::TurnPrefixFingerprint::default(),
                },
            ),
            event(
                9,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "final".to_owned(),
                },
            ),
        ]
    }

    #[test]
    fn test_session_file_matches_record_sample_asset_181() {
        test_session_file_matches_record_sample_asset();
    }

    #[test]
    fn test_session_file_matches_record_sample_asset() {
        // The scripted-session kind sequence must match the contract-155
        // record-sample asset shape for shape: one reasoning line, per-branch
        // assistant lines, adjacent tool pairs, the usage row at the turn
        // tail (contract 155).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch = record_sample_batch();
        store.append_batch(&id, &batch).expect("persists");
        let loaded = store.resume(&id).expect("resumes");
        let kinds: Vec<&str> = loaded.events.iter().map(|e| e.kind.type_name()).collect();
        assert_eq!(
            kinds,
            vec![
                "user_prompt",
                "turn_started",
                "reasoning_text",
                "assistant_text",
                "tool_call",
                "tool_result",
                "turn_usage",
                "assistant_text",
            ],
            "kind sequence matches the record-sample asset shape"
        );
        // The asset's shape invariants, checked directly: the usage row
        // rides the turn tail and the tool pair stays adjacent.
        let asset_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../specs/assets/shadow-155-session-record-sample.jsonl");
        let asset = std::fs::read_to_string(asset_path).expect("asset reads");
        // The asset's HEADER is part of the field-by-field sample (review
        // fix): its version must equal the live constant, and the scripted
        // session the test just wrote must carry the same header version —
        // a bumped constant with a stale asset can no longer drift past
        // this guard.
        let asset_header: serde_json::Value =
            serde_json::from_str(asset.lines().next().unwrap_or_default())
                .expect("asset header parses");
        assert_eq!(
            asset_header
                .get("version")
                .and_then(serde_json::Value::as_u64),
            Some(u64::from(shadow_protocol::CURRENT_SESSION_VERSION)),
            "asset header version equals CURRENT_SESSION_VERSION"
        );
        let written_path = store.sessions_dir().join(format!("{id}.jsonl"));
        let written_header: serde_json::Value = serde_json::from_str(
            std::fs::read_to_string(&written_path)
                .expect("session file reads")
                .lines()
                .next()
                .unwrap_or_default(),
        )
        .expect("written header parses");
        assert_eq!(
            written_header
                .get("version")
                .and_then(serde_json::Value::as_u64),
            Some(u64::from(shadow_protocol::CURRENT_SESSION_VERSION)),
            "written session header matches the asset's version"
        );
        let asset_kinds: Vec<String> = asset
            .lines()
            .skip(1)
            .filter_map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).ok()?;
                value
                    .pointer("/kind/type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(
            asset_kinds.first().map(String::as_str),
            Some("user_prompt"),
            "asset starts with the prompt row"
        );
        assert!(
            asset_kinds_check(&asset_kinds),
            "asset keeps one reasoning line and a turn-tail usage row"
        );
    }

    // --- contract 199: resume reconstruction mode transforms -----------------

    fn partial_event(seq: u64, mode: Option<&str>, pivot: Option<u64>) -> Event {
        event(
            seq,
            "compact-1",
            EventKind::Compaction {
                reason: "manual".to_owned(),
                strategy: "full".to_owned(),
                tokens_before: 100,
                tokens_after: 20,
                summary: Some("the summary body".to_owned()),
                mode: mode.map(str::to_owned),
                pivot_seq: pivot,
                cleared: None,
            },
        )
    }

    fn user_event(seq: u64, text: &str) -> Event {
        event(
            seq,
            "turn-1",
            EventKind::UserPrompt {
                text: text.to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
        )
    }

    #[test]
    fn test_resume_reconstruct_from_mode() {
        // `from` (contract 199): messages stamped ≤ pivot survive verbatim,
        // the summary marker is appended — and the first message keeps the
        // user role.
        let events = [
            user_event(1, "first"),
            user_event(2, "second"),
            user_event(3, "third"),
            partial_event(4, Some("from"), Some(1)),
        ];
        let messages = reconstruct_messages(&events);
        assert_eq!(messages.len(), 2, "kept first + marker: {messages:?}");
        assert_eq!(messages[0].role, "user", "first message role is user");
        assert_eq!(
            messages[0].content.as_deref(),
            Some("first"),
            "kept verbatim"
        );
        assert!(
            messages[1]
                .content
                .as_deref()
                .is_some_and(|c| c.starts_with("[compacted session summary]"))
        );
    }

    #[test]
    fn test_resume_reconstruct_up_to_mode_user_first() {
        // `up_to` (contract 199): the summary marker leads, the kept tail
        // (stamps > pivot) follows — the first message is the user-role
        // marker either way.
        let events = [
            user_event(1, "first"),
            user_event(2, "second"),
            user_event(3, "third"),
            partial_event(4, Some("up_to"), Some(1)),
        ];
        let messages = reconstruct_messages(&events);
        assert_eq!(messages.len(), 3, "marker + two kept: {messages:?}");
        assert_eq!(messages[0].role, "user");
        assert!(
            messages[0]
                .content
                .as_deref()
                .is_some_and(|c| c.starts_with("[compacted session summary]"))
        );
        assert_eq!(messages[1].content.as_deref(), Some("second"));
        assert_eq!(messages[2].content.as_deref(), Some("third"));
    }

    #[test]
    fn test_resume_stamped_reconstruction_carries_seqs() {
        // The stamped variant (contract 199) pairs every message with the
        // seq of the event that produced it — the pivot identity a partial
        // round survives resume with.
        let events = [
            user_event(7, "first"),
            user_event(9, "second"),
            partial_event(11, Some("from"), Some(7)),
        ];
        let (messages, seqs) = reconstruct_messages_stamped(&events);
        assert_eq!(messages.len(), seqs.len());
        assert_eq!(seqs, vec![7, 11], "kept message stamp + marker stamp");
    }

    #[test]
    fn test_resume_replays_lsp_diagnostics_injected() {
        // Contract 204 (review round D1): the injected diagnostics block
        // replays byte-for-byte — the live turn's provider prefix contained
        // this user message, so a resume that dropped it would break the
        // cache prefix and lose context the model actually received.
        let block = "<new-diagnostics>The following new diagnostic issues were detected:\n\n\
                     /tmp/x/src/main.rs:1:1: [Error] boom\n\
                     </new-diagnostics>";
        let events = [
            user_event(1, "question"),
            event(
                2,
                "turn-1",
                EventKind::LspDiagnosticsInjected {
                    server: "rust".to_owned(),
                    content: block.to_owned(),
                    summary: String::new(),
                    preview: Vec::new(),
                },
            ),
        ];
        let (messages, _) = reconstruct_messages_stamped(&events);
        assert!(
            messages
                .iter()
                .any(|message| message.role == "user" && message.content.as_deref() == Some(block)),
            "the diagnostics block replays byte-for-byte: {messages:?}"
        );
    }

    /// The injected-family variant names in the protocol's single dual-side
    /// accessor (`injected_reminder_text`), scanned from its match arms
    /// (the structural half of the replay guard). Scanning the ACCESSOR —
    /// not the enum through a naming heuristic — is the fix itself: the
    /// 97afaf5 review caught `MemoryStaleReminder`, a family member not
    /// named `*Injected`, slipping past the old ends-with-`Injected` scan
    /// in both this guard and the reconstruct match it policed.
    fn injected_variant_names(source: &str) -> Vec<String> {
        let accessor = source
            .find("pub fn injected_reminder_text")
            .expect("the protocol's injected accessor is present");
        let body = &source[accessor..];
        let catch_all = body
            .find("_ => None")
            .expect("the accessor's catch-all arm is present");
        let mut names = Vec::new();
        for line in body[..catch_all].lines() {
            // Or-pattern arms continue with a leading `|` on their own
            // lines — strip it before the variant prefix.
            let trimmed = line.trim();
            let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed).trim_start();
            let Some(name) = trimmed.strip_prefix("Self::") else {
                continue;
            };
            let name = name.split('{').next().unwrap_or(name).trim();
            if !name.is_empty() && !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        }
        names
    }

    #[test]
    fn test_file_change_notice_roundtrip() {
        // Contract 225 wire face: the FileChangeNotice event round-trips
        // serde byte-for-byte, rides the injected-reminder accessor (so a
        // resume rebuilds the notice as a user message), and carries the
        // v26 vocabulary version.
        let kind = EventKind::FileChangeNotice {
            path: "/tmp/x/target.txt".to_owned(),
            content: "NOTICE-BODY".to_owned(),
        };
        let json = serde_json::to_string(&kind).expect("serializes");
        assert!(
            json.contains(r#""type":"file_change_notice""#),
            "snake_case tag: {json}"
        );
        let back: EventKind = serde_json::from_str(&json).expect("roundtrips");
        assert_eq!(back, kind, "serde byte-for-byte");
        assert_eq!(
            back.min_session_version(),
            shadow_protocol::SESSION_VERSION_FILE_CHANGE_NOTICE,
            "the kind's vocabulary version is the v26 constant"
        );
        let events = [event(1, "turn-1", kind)];
        let (messages, _) = reconstruct_messages_stamped(&events);
        assert!(
            messages.iter().any(|message| message.role == "user"
                && message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("NOTICE-BODY"))),
            "the notice replays as a user message on resume: {messages:?}"
        );
    }

    #[test]
    fn test_lua_run_report_roundtrip() {
        // Contract 227 wire face: the LuaRunReport event round-trips serde
        // byte-for-byte and carries the v27 vocabulary version. It is pure
        // telemetry — deliberately NOT an injected-reminder family member,
        // so a resumed session reconstructs no report message.
        let kind = EventKind::LuaRunReport {
            tool: "scraper".to_owned(),
            call_id: Some("call-1".to_owned()),
            ok: true,
            wall_ms: 33,
            cpu_ms: Some(9),
            memory_bytes: 2048,
            error_kind: None,
            error: None,
            terminal_output: Some("script says hi".to_owned()),
        };
        let json = serde_json::to_string(&kind).expect("serializes");
        assert!(
            json.contains(r#""type":"lua_run_report""#),
            "snake_case tag: {json}"
        );
        let back: EventKind = serde_json::from_str(&json).expect("roundtrips");
        assert_eq!(back, kind, "serde byte-for-byte");
        assert_eq!(
            back.min_session_version(),
            shadow_protocol::SESSION_VERSION_LUA_RUN_REPORT,
            "the kind's vocabulary version is the v27 constant"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one behavioral replay case per injected family member, kept adjacent in a single fixtures list (the 97afaf5 guard)"
    )]
    fn test_resume_replays_every_injected_channel() {
        // Structural guard (review round D1; the 97afaf5 revision): every
        // event kind the protocol's injected_reminder_text accessor names
        // must replay inside reconstruct_messages_stamped — through the
        // accessor itself, never a re-enumeration (the accessor's doc
        // forbids hand-enumerating the family: the 97afaf5 review caught
        // MemoryStaleReminder dropped into `_ => {}` exactly that way).
        // The behavioral half proves each family member actually replays
        // and pins the case count to the scanned family so a future member
        // without a behavioral case fails here.
        let event_source = include_str!("../../shadow-protocol/src/event.rs");
        let run_source = include_str!("run.rs");
        let names = injected_variant_names(event_source);
        assert!(
            names.len() >= 6,
            "the scan sees every injected channel: {names:?}"
        );
        let reconstruct_start = run_source
            .find("pub(crate) fn reconstruct_messages_stamped")
            .expect("the reconstruct fn is present");
        // The scan covers ONLY the fn's own body (review round #11): the
        // pre-fix slice ran to EOF, so a stray `EventKind::*` construction
        // anywhere below — persist paths, mod tests — satisfied these
        // contains-checks with no replay arm existing. A top-level item
        // ends at its first column-0 `"\n}"` (nested closing braces are
        // indented), which uniquely terminates the fn.
        let body_end = run_source[reconstruct_start..]
            .find("\n}")
            .expect("a top-level fn ends at its column-0 closing brace");
        let reconstruct_body = &run_source[reconstruct_start..reconstruct_start + body_end + 2];
        // The single-source replay: the body routes the family through the
        // protocol accessor instead of per-variant arms (a hand enumeration
        // is what stranded MemoryStaleReminder in `_ => {}`).
        assert!(
            reconstruct_body.contains("injected_reminder_text()"),
            "reconstruct_messages_stamped must replay the injected family through the protocol accessor"
        );

        // Behavioral half: every current channel's content lands as a user
        // message in the rebuilt conversation.
        let events = [
            event(
                1,
                "turn-1",
                EventKind::LazyInstructionInjected {
                    path: "/tmp/instructions/a.md".to_owned(),
                    content: "MARKER-lazy".to_owned(),
                },
            ),
            event(
                2,
                "turn-1",
                EventKind::TodoReminderInjected {
                    content: "MARKER-todo".to_owned(),
                },
            ),
            event(
                3,
                "turn-1",
                EventKind::HookContextInjected {
                    hook: "demo".to_owned(),
                    event: "user_prompt_submit".to_owned(),
                    content: "MARKER-hook".to_owned(),
                },
            ),
            event(
                4,
                "turn-1",
                EventKind::MemoryRecallInjected {
                    topics: vec!["topic-a".to_owned()],
                    content: "MARKER-recall".to_owned(),
                },
            ),
            event(
                5,
                "turn-1",
                EventKind::LspDiagnosticsInjected {
                    server: "rust".to_owned(),
                    content: "MARKER-diagnostics".to_owned(),
                    summary: String::new(),
                    preview: Vec::new(),
                },
            ),
            event(
                6,
                "turn-1",
                EventKind::MemoryStaleReminder {
                    topics: vec!["topic-b".to_owned()],
                    content: "MARKER-stale".to_owned(),
                },
            ),
            event(
                7,
                "turn-1",
                EventKind::FileChangeNotice {
                    path: "/tmp/x/target.txt".to_owned(),
                    content: "MARKER-change".to_owned(),
                },
            ),
        ];
        // One behavioral case per scanned family member: a kind added to
        // the accessor without a case here (or a case orphaned by a
        // removal) breaks the count, so the halves cannot drift apart.
        assert_eq!(
            events.len(),
            names.len(),
            "one behavioral replay case per injected family member: {names:?}"
        );
        let (messages, _) = reconstruct_messages_stamped(&events);
        for marker in [
            "MARKER-lazy",
            "MARKER-todo",
            "MARKER-hook",
            "MARKER-recall",
            "MARKER-diagnostics",
            "MARKER-stale",
            "MARKER-change",
        ] {
            assert!(
                messages.iter().any(|message| message.role == "user"
                    && message
                        .content
                        .as_deref()
                        .is_some_and(|content| content.contains(marker))),
                "{marker} replays as a user message: {messages:?}"
            );
        }
    }
    #[test]
    fn test_lsp_reap_lsp_is_the_single_production_teardown() {
        // Review round #14: the session-end LSP teardown was four verbatim
        // if-let blocks with per-site comments — the D6 drift class on the
        // teardown side (rpc's EOF arm was itself restored by a review
        // round as exactly that kind of missed arm). The uniqueness is
        // structural: outside test modules `shutdown_all` appears exactly
        // once — inside `reap_lsp` — every session entry calls `reap_lsp`,
        // and `serve` stays the documented process-lifetime exemption.
        // The interactive face is a LAYER: it is read at RUNTIME (entry file
        // plus every submodule) rather than through `include_str!`, because a
        // compile-time include of one file goes vacuous the moment a teardown
        // call site moves into a submodule.
        let interactive_layer = {
            fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    return;
                };
                let mut subdirs = Vec::new();
                for entry in entries {
                    let path = entry.expect("dir entry reads").path();
                    if path.is_dir() {
                        subdirs.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        out.push(path);
                    }
                }
                subdirs.sort();
                for sub in subdirs {
                    walk(&sub, out);
                }
            }
            let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let mut files = vec![src.join("interactive.rs")];
            let mut children = Vec::new();
            walk(&src.join("interactive"), &mut children);
            children.sort();
            files.extend(children);
            assert!(
                files.len() > 1,
                "the interactive layer is more than its entry file"
            );
            let mut text = String::new();
            for path in files {
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
                text.push_str(&source);
                text.push('\n');
            }
            text
        };
        for (file, source, may_reap) in [
            ("run.rs", include_str!("run.rs").to_owned(), true),
            ("interactive.rs", interactive_layer, true),
            ("rpc.rs", include_str!("rpc.rs").to_owned(), true),
            ("serve.rs", include_str!("serve.rs").to_owned(), false),
        ] {
            // The production face ends where the test module begins.
            let production = source.split("#[cfg(test)]").next().expect("split yields");
            let teardowns = production.matches(".shutdown_all()").count();
            let reaps = production.matches("reap_lsp(").count();
            if file == "run.rs" {
                assert_eq!(
                    teardowns, 1,
                    "run.rs: the one production shutdown_all lives in reap_lsp"
                );
                assert!(
                    production.contains("pub(crate) async fn reap_lsp"),
                    "run.rs hosts the single teardown point"
                );
            } else if may_reap {
                assert_eq!(
                    teardowns, 0,
                    "{file}: no inline teardown blocks (call reap_lsp)"
                );
                assert!(reaps >= 1, "{file}: the exit funnel calls reap_lsp");
            } else {
                assert_eq!(
                    teardowns, 0,
                    "serve.rs: process-lifetime manager, no session teardown"
                );
                assert_eq!(
                    reaps, 0,
                    "serve.rs: the documented exemption never reaps per session"
                );
            }
        }
    }

    // --- Contract 205: resume follows the session header, not the flag ---

    #[test]
    fn test_resume_profile_follows_session_header_not_flag() {
        // The session header is the profile's resume-time single source:
        // launching with --minimal (the flag folded Minimal) over a Full
        // session resolves the EFFECTIVE profile back to Full, zero errors.
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut agent = wired_agent(&dir);
        let mut persisted = true;
        let resolved = super::resolve_session(
            &store,
            &mut agent,
            "deepseek-v4-flash",
            shadow_protocol::StartupProfile::Minimal,
            Some(&id),
            &mut persisted,
            false,
            true,
        );
        let (resolved_id, _events) = resolved.expect("resume resolves");
        assert_eq!(resolved_id, id, "the same session resumes");
        assert!(persisted);
        // The header is the profile's resume-time single source: the seed
        // replays under the session's OWN profile — the launch flag loses.
        let mut seeded = wired_agent(&dir);
        let loaded = super::seed_from_store(&mut seeded, &id, &store).expect("seeds");
        assert_eq!(
            loaded.startup_profile,
            shadow_protocol::StartupProfile::Full,
            "the header profile wins over the launch flag"
        );
    }

    #[test]
    fn test_resume_seed_lands_after_assembly_arms_lazy_dedup() {
        // 205 review F1 regression pin: the assembly arms the
        // lazy-instruction tracker; the resume seed re-enters the injected
        // paths into THAT armed set. The 205 reorder seeded BEFORE the arm
        // — seed_lazy_injected_from_events hit an unarmed tracker and
        // silently no-oped, so the resumed session re-injected a duplicate
        // reminder and broke the wire prefix. The restored order (assembly
        // → resolution) leaves the dedup set populated.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "mod/AGENTS.md", "mod guidance\n");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads trusted config");
        assert!(config.project_trusted(), "the fixture must arm a tracker");
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let injected = shadow_protocol::Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "t1".to_owned(),
            kind: shadow_protocol::EventKind::LazyInstructionInjected {
                path: dir.join("mod").join("AGENTS.md").display().to_string(),
                content: "<system-reminder>mod guidance</system-reminder>".to_owned(),
            },
            origin: None,
        };
        store.append(&id, &injected).expect("appends");
        // The restored order: assembly FIRST (arms the tracker), then the
        // resume seed — the dedup set ends up holding the injected path.
        let mut agent = wired_agent(&dir);
        super::apply_memory_instructions_for_profile(
            &mut agent,
            Some(&config),
            StartupProfile::Full,
        )
        .expect("the assembly arms the tracker");
        assert_eq!(
            agent.lazy_injected_count(),
            Some(0),
            "armed, nothing seeded yet"
        );
        let mut persisted = true;
        super::resolve_session(
            &store,
            &mut agent,
            "deepseek-v4-flash",
            shadow_protocol::StartupProfile::Full,
            Some(&id),
            &mut persisted,
            false,
            true,
        )
        .expect("resume resolves");
        assert_eq!(
            agent.lazy_injected_count(),
            Some(1),
            "the seeded injection re-entered the armed dedup set"
        );
    }

    #[test]
    fn test_cli_minimal_session_header_records_profile() {
        // The run-side create path: a fresh session under the Minimal
        // profile records "minimal" on its header line (the full binary
        // face rides the cli.rs integration test).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store
            .create(
                "deepseek-v4-flash",
                shadow_protocol::StartupProfile::Minimal,
            )
            .expect("creates");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(
            loaded.header.startup_profile,
            shadow_protocol::StartupProfile::Minimal
        );
    }

    #[test]
    fn test_minimal_rpc_folds_with_zero_persistence() {
        // The rpc face has NO session persistence (contract 193) and, in
        // the 205 skeleton, no other profile consumer — the observable
        // face is the dispatch fold reaching the rpc invocation (the flag
        // parses on rpc) plus the zero-session invariant. Amended-scenario
        // note (205 review F8): the earlier "factory receives Minimal"
        // premise threaded a param rpc could not consume; the assembly
        // threading lands with 206/207 together with its real consumer.
        let cli = <crate::Cli as clap::Parser>::try_parse_from(["shadow", "--minimal", "rpc"])
            .expect("parses");
        assert!(
            cli.session.minimal,
            "--minimal parses on the top-level session placement"
        );
        assert_eq!(
            crate::fold_startup_profile(cli.session.minimal, None),
            shadow_protocol::StartupProfile::Minimal,
            "the dispatch fold reaches the rpc invocation"
        );
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        assert!(
            store.session_summaries().is_empty(),
            "the rpc face persists no session (contract 193 invariant)"
        );
    }

    // --- Contract 205 Phase 0: the Full-profile assembly baseline --------

    /// Builds the Full-baseline fixture project: a git root, one AGENTS.md
    /// instruction file, one discoverable skill, and one command hook (the
    /// hook rides the GLOBAL layer — the project layer strips shell hooks
    /// with a recorded security violation). Shared by every Full-profile
    /// golden test (contracts 205/206/207).
    fn full_baseline_fixture() -> (std::path::PathBuf, std::path::PathBuf, TempDirGuard) {
        let (dir, guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            "AGENTS.md",
            "baseline fixture project instruction line\n",
        );
        write_tree_file(
            &dir,
            ".shadow/skills/demo/SKILL.md",
            "---\nname: demo\ndescription: Demo skill for the baseline fixture\n---\nDemo body\n",
        );
        let global = dir.join("global-shadow.toml");
        write_tree_file(
            &dir,
            "global-shadow.toml",
            "[hooks.pre_tool_use]\ncommand = \"echo hooked\"\n",
        );
        (dir, global, guard)
    }

    #[test]
    fn test_full_profile_assembly_is_byte_identical() {
        // Contract 205 Full invariant, snapshot-first discipline: the three
        // Full assembly faces (composed system prompt, tool registry
        // listing, hooks registration) stay byte-identical to the committed
        // pre-minimal baseline. Volatile fields (fixture cwd, OS version
        // probe, composition date) are normalized to placeholders on BOTH
        // sides; every other byte is pinned. Contracts 206/207 layer their
        // own Full invariants over the same baseline.
        let (dir, global, _guard) = full_baseline_fixture();
        let config = shadow_config::ConfigLoader::new(Arc::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()))
        .with_global_path(&global)
        .with_project_dir(&dir)
        .with_project_trust(true)
        .load()
        .expect("fixture config loads");

        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set")
            .clone();
        // The date placeholder comes from the SAME clock the composition
        // read, not the wall clock — the two can disagree around midnight.
        let today = agent.frozen_session_date().to_string();
        assert_eq!(
            normalize_full_baseline(&prompt, &dir, &today),
            include_str!("../tests/fixtures/full_baseline_prompt.txt"),
            "the composed Full prompt drifted from the committed baseline"
        );

        let registry = builtin_registry();
        let pairs = shadow_core::prompt::registry_tool_pairs(&registry);
        assert_eq!(
            format!("{pairs:?}"),
            include_str!("../tests/fixtures/full_baseline_tools.txt").trim_end(),
            "the Full tool listing (names + descriptions, insertion order) drifted"
        );

        let entries = shadow_config::hooks_from_config(Some(&config)).expect("hooks parse");
        assert_eq!(
            format!("{entries:?}"),
            // `name: None` joined the Debug shape with the config `name` key
            // (2026-10-27): the baseline pins the ASSEMBLY's resolved entries,
            // so a new field is a legitimate change to this string as long as
            // it stays an explicit one.
            "[HookEntry { event: \"pre_tool_use\", matcher: None, name: None, command: \
             Shell(\"echo hooked\"), timeout_ms: 5000, failure_policy: Continue, \
             on_timeout: Pass, mode: Sync, env: {} }]",
            "the Full hooks registration drifted"
        );
    }

    /// Normalizes the volatile fields of a composed Full prompt (the fixture
    /// cwd path, the OS version probe line, the composition date) to
    /// placeholders, so the committed golden stays stable across machines
    /// and days while every static byte stays pinned. The golden file holds
    /// the same placeholders.
    fn normalize_full_baseline(prompt: &str, dir: &std::path::Path, today: &str) -> String {
        let cwd = dir.to_string_lossy().into_owned();
        let mut lines: Vec<&str> = prompt
            .lines()
            .map(|line| {
                if line.starts_with(" - OS Version: ") {
                    " - OS Version: <OS_VERSION>"
                } else if line.starts_with(" - Search tools: ") {
                    // The entry is machine-volatile (the session probe
                    // result): its exact bytes have their own dedicated
                    // tests in shadow-core's prompt module.
                    " - Search tools: <SEARCH_TOOLS>"
                } else {
                    line
                }
            })
            .collect();
        // A machine without the tools renders no entry line at all —
        // insert the placeholder so the golden stays stable across both
        // shapes (anchored after the OS-version line like every probed
        // fact).
        if !lines
            .iter()
            .any(|line| line.starts_with(" - Search tools: "))
        {
            let anchor = lines
                .iter()
                .position(|line| line.starts_with(" - OS Version: "))
                .unwrap_or_else(|| panic!("the environment block carries the anchors"));
            lines.insert(anchor + 1, " - Search tools: <SEARCH_TOOLS>");
        }
        lines
            .join("\n")
            .replace(&cwd, "<FIXTURE_CWD>")
            .replace(today, "<DATE>")
    }

    // --- Contract 206: minimal prompt and tool face ----------------------

    /// An agent wired like `wired_agent` but with the Minimal core registry
    /// and a scripted multi-turn provider — the harness for the loop-level
    /// Minimal behavior tests.
    fn minimal_agent(cwd: &Path, turns: Vec<Vec<shadow_provider::ProviderChunk>>) -> AgentLoop {
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("wired", turns));
        let registry = Arc::new(shadow_core::builtin::minimal_core_registry());
        let context = Arc::new(ToolContext::new(cwd.to_owned(), std::env::temp_dir()));
        context.set_session_id(Some("tasks-under-test".to_owned()));
        AgentLoop::new(provider, registry, context)
    }

    /// Scripted entries for one agentic turn: the model's tool-call
    /// response, then the plain-text continuation response that closes the
    /// turn (each inner `Vec` is one provider response).
    fn tool_turn(
        call_id: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> Vec<Vec<shadow_provider::ProviderChunk>> {
        vec![
            vec![shadow_provider::ProviderChunk::ToolCall {
                call_id: call_id.to_owned(),
                tool_name: tool_name.to_owned(),
                arguments,
            }],
            vec![shadow_provider::ProviderChunk::Text {
                text: "next".to_owned(),
            }],
        ]
    }

    /// Seeds one open task through the session store writer under the same
    /// session id the test agents wire (contract 174 revision).
    fn seed_open_task(cwd: &Path) {
        let path = shadow_core::builtin::TaskStore::path(cwd, "tasks-under-test");
        shadow_core::builtin::TaskStore::store(
            &path,
            &shadow_core::builtin::TaskStoreFile {
                next_id: 2,
                completed_since: None,
                tasks: vec![shadow_core::builtin::TaskEntry {
                    id: "1".to_owned(),
                    subject: "open work item".to_owned(),
                    description: String::new(),
                    status: shadow_core::builtin::TaskStatus::Pending,
                    active_form: None,
                }],
            },
        )
        .expect("seeds");
    }

    #[test]
    fn test_minimal_prompt_composition_three_parts() {
        // Contract 206: the Minimal composition point emits exactly the
        // three parts — the baseline-minimal identity sentence, the CWD
        // line and the Date line. None of the four discovery layers (and
        // no fixture discovery text) appears.
        let (dir, global, _guard) = full_baseline_fixture();
        let config = shadow_config::ConfigLoader::new(Arc::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()))
        .with_global_path(&global)
        .with_project_dir(&dir)
        .with_project_trust(true)
        .load()
        .expect("fixture config loads");
        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Minimal,
        );
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set")
            .clone();
        assert!(
            prompt.contains("You are shadow, a fast, lightweight coding agent"),
            "baseline-minimal identity sentence present"
        );
        let cwd_line = format!("Current working directory: {}", dir.display());
        assert!(prompt.contains(&cwd_line), "CWD line present: {prompt}");
        let today = agent.frozen_session_date().to_string();
        assert!(
            prompt.contains(&format!("Today's date: {today}")),
            "Date line present"
        );
        for marker in [
            "<project-context>",
            "<memory>",
            "<available_skills>",
            "<available_agents>",
            "baseline fixture project instruction line",
            "Demo skill for the baseline fixture",
        ] {
            assert!(!prompt.contains(marker), "no discovery face: {marker}");
        }
    }

    #[test]
    fn test_minimal_skips_all_discoverers() {
        // Contract 206: same fixture, two assemblies. Full discovers the
        // instruction chain and the skill listing (proving the fixtures are
        // discoverable); Minimal produces zero discovery-layer text — the
        // loaders never ran, so nothing they would have injected appears.
        let (dir, global, _guard) = full_baseline_fixture();
        let config = shadow_config::ConfigLoader::new(Arc::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()))
        .with_global_path(&global)
        .with_project_dir(&dir)
        .with_project_trust(true)
        .load()
        .expect("fixture config loads");

        let mut full = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut full,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let full_prompt = full.context_manager().system_prompt().expect("full set");
        assert!(
            full_prompt.contains("baseline fixture project instruction line"),
            "control: the instruction fixture is discoverable under Full"
        );
        assert!(
            full_prompt.contains("Demo skill for the baseline fixture"),
            "control: the skill fixture is discoverable under Full"
        );

        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Minimal,
        );
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set")
            .clone();
        for marker in [
            "<project-context>",
            "<memory>",
            "<available_skills>",
            "<available_agents>",
            "baseline fixture project instruction line",
            "Demo skill for the baseline fixture",
        ] {
            assert!(!prompt.contains(marker), "zero discovery text: {marker}");
        }
    }

    #[test]
    fn test_minimal_compose_skips_environment_collection() {
        // Contract 206 revision (review fix PR-12, review round honesty):
        // the Minimal branch resolves BEFORE any environment collection —
        // the git walk and the `which` probes that `frozen_prompt_context`
        // pays for never run under Minimal (the environment layer is None
        // there regardless), while the Full arm keeps its session snapshot.
        // This is a STRUCTURAL guard: it pins the composition function's
        // shape (profile first; the Minimal arm's cheap cwd/date facts; the
        // snapshot call last), which is the strongest assertion a
        // source-scan can make about an invocation COUNT — the zero-call
        // claim itself follows from the shape, not from a runtime counter.
        let source = include_str!("run.rs");
        let start = source
            .find("fn compose_session_prompt(")
            .expect("composition fn present");
        let tail = &source[start..];
        let end = tail.find("\n/// ").map_or(tail.len(), |rel| rel);
        let body = &tail[..end];
        let minimal_pos = body.find("is_minimal()").expect("profile check present");
        let cheap_cwd_pos = body
            .find("tool_context()")
            .expect("Minimal arm's cwd straight from the tool context");
        let cheap_date_pos = body
            .find("frozen_session_date()")
            .expect("Minimal arm's date straight from the frozen slot");
        let snapshot_pos = body
            .find("frozen_prompt_context()")
            .expect("Full-arm snapshot call present");
        assert!(
            minimal_pos < cheap_cwd_pos
                && cheap_cwd_pos < snapshot_pos
                && minimal_pos < cheap_date_pos
                && cheap_date_pos < snapshot_pos,
            "the profile is resolved first, the Minimal arm renders its cheap \
             facts, and only the Full arm reaches the environment snapshot"
        );
    }

    #[test]
    fn test_minimal_does_not_enable_lazy_instructions() {
        // Contract 206: even a TRUSTED project arms no lazy tracker under
        // Minimal — the enable call is inside the skipped Full branch. The
        // Full control proves the fixture would arm one.
        let (dir, global, _guard) = full_baseline_fixture();
        let config = shadow_config::ConfigLoader::new(Arc::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()))
        .with_global_path(&global)
        .with_project_dir(&dir)
        .with_project_trust(true)
        .load()
        .expect("trusted fixture config loads");

        let mut full = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut full,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        assert!(
            full.lazy_injected_count().is_some(),
            "control: a trusted Full assembly arms the lazy tracker"
        );

        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Minimal,
        );
        assert!(
            agent.lazy_injected_count().is_none(),
            "Minimal arms no lazy tracker, trusted or not"
        );
    }

    #[tokio::test]
    async fn test_minimal_permissions_pipeline_intact() {
        // Contract 206: the narrowed registry rides the SAME execpolicy
        // pipeline — for each probed (mode, command) pair the Minimal
        // verdict equals the Full verdict, and the mode semantics read
        // through: `npm install lodash` is Ask-classified (035 baseline),
        // so ask and never both refuse it headless (no operator); the
        // heuristic-safe `echo` executes under every mode — auto-approval
        // included. (The allow-mode auto-approval of an Ask-classified
        // command is pinned at the model level by the contract-035 tests;
        // dispatching it here would run real npm.) The status-bar label
        // face is the TUI's own (pinned by contract 205's marker test);
        // nothing in this assembly touches it.
        let probes = [
            ("ask", "npm install lodash", false),
            ("ask", "echo pipeline-probe", true),
            ("never", "npm install lodash", false),
            ("never", "echo pipeline-probe", true),
            ("allow", "echo pipeline-probe", true),
        ];
        for (mode, command, executes) in probes {
            let (dir, _guard) = temp_dir();
            let turns = tool_turn("c-perm", "bash", serde_json::json!({ "command": command }));
            let mut outcomes = Vec::new();
            for profile in [
                shadow_protocol::StartupProfile::Full,
                shadow_protocol::StartupProfile::Minimal,
            ] {
                let provider: Arc<dyn shadow_provider::Provider> =
                    Arc::new(ScriptedProvider::new("wired", turns.clone()));
                let registry = Arc::new(if profile.is_minimal() {
                    shadow_core::builtin::minimal_core_registry()
                } else {
                    builtin_registry()
                });
                let gate = Arc::new(shadow_core::toolkit::PolicyGate::new(
                    crate::permission_model(
                        false,
                        mode,
                        shadow_execpolicy::rules::RuleFile::default(),
                    ),
                ));
                let context = Arc::new(
                    ToolContext::new(dir.clone(), std::env::temp_dir()).with_permission(gate),
                );
                let mut agent = AgentLoop::new(provider, registry, context);
                agent.inject("probe").expect("injects");
                let events = agent.run_turn().await.expect("turn runs");
                let verdict = events.iter().find_map(|event| match &event.kind {
                    EventKind::ToolResult {
                        call_id,
                        ok,
                        tool_name,
                        ..
                    } if call_id == "c-perm" => Some((*ok, tool_name.clone())),
                    _ => None,
                });
                outcomes.push(verdict.expect("the bash call produced a tool result"));
            }
            assert_eq!(
                outcomes[0], outcomes[1],
                "{mode} / {command}: the Minimal verdict equals the Full verdict"
            );
            let (ok, tool_name) = outcomes[1].clone();
            assert_eq!(tool_name.as_deref(), Some("bash"));
            assert_eq!(ok, executes, "{mode} / {command}: mode semantics hold");
        }
    }

    #[test]
    fn test_todo_updated_replayed_on_resume_stream() {
        // Contract 174 revision (2026-09-24): the task-snapshot event is
        // projection-only. A resume replays the EVENT stream (the TUI panel
        // rebuilds from it) while reconstruct_messages derives NO model
        // message from it — the prefix stays byte-identical whether or not
        // the snapshot ever existed.
        let snap = shadow_protocol::TaskSnapshot {
            id: "1".to_owned(),
            subject: "ship it".to_owned(),
            status: "pending".to_owned(),
            active_form: Some("shipping it".to_owned()),
        };
        let event = shadow_protocol::Event {
            seq: 7,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TodoUpdated { tasks: vec![snap] },
            origin: None,
        };
        // The wire line roundtrips verbatim (the replay fidelity face).
        let line = serde_json::to_string(&event).expect("serializes");
        let back: shadow_protocol::Event = serde_json::from_str(&line).expect("deserializes");
        assert_eq!(back, event);
        // reconstruct_messages derives nothing from a projection event.
        let events = vec![event];
        let (messages, _seqs) = super::reconstruct_messages_stamped(&events);
        assert!(
            !messages
                .iter()
                .any(|m| m.content.as_deref().is_some_and(|c| c.contains("ship it"))),
            "no model message may derive from a projection-only snapshot"
        );
    }

    #[tokio::test]
    async fn test_minimal_injectors_bypassed() {
        // Contract 206 (174 revision): with the task tools unregistered the
        // reminder boundary is never installed — across eleven idle turns
        // over a store with open work, zero reminders fire. The
        // Full-registry control proves the seeded state WOULD fire at the
        // threshold (the 174 reminder after ten untouched turns). The guard
        // binds under its underscore name: alive to scope end (the seeded
        // state must outlive both agents) without suppressing its Drop
        // cleanup.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, "notes.txt", "readable body\n");
        seed_open_task(&dir);
        let turns: Vec<Vec<shadow_provider::ProviderChunk>> = (0..11)
            .flat_map(|n| {
                tool_turn(
                    &format!("c-read-{n}"),
                    "read",
                    serde_json::json!({ "path": dir.join("notes.txt").to_string_lossy() }),
                )
            })
            .collect();

        let mut minimal = minimal_agent(&dir, turns.clone());
        for turn in 0..11 {
            minimal.inject(&format!("turn {turn}")).expect("injects");
            let events = minimal.run_turn().await.expect("turn runs");
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event.kind, EventKind::TodoReminderInjected { .. })),
                "turn {turn}: no reminder fires without the registered face"
            );
        }

        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("wired", turns));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        context.set_session_id(Some("tasks-under-test".to_owned()));
        let mut full = AgentLoop::new(provider, registry, context);
        let mut reminder_fired = false;
        for turn in 0..11 {
            full.inject(&format!("turn {turn}")).expect("injects");
            let events = full.run_turn().await.expect("turn runs");
            reminder_fired |= events
                .iter()
                .any(|event| matches!(event.kind, EventKind::TodoReminderInjected { .. }));
        }
        assert!(
            reminder_fired,
            "control: the Full assembly fires the reminder at the threshold"
        );
    }

    #[tokio::test]
    async fn test_minimal_no_subagent_derivation() {
        // Contract 206: task is outside the core six — a task call surfaces
        // as an unknown tool (failed result, no execution) and no subagent
        // process or events exist (every event stays parent-originated).
        let (dir, _guard) = temp_dir();
        let mut script = tool_turn(
            "c-task",
            "task",
            serde_json::json!({ "description": "derive", "prompt": "derive" }),
        );
        script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut agent = minimal_agent(&dir, script);
        agent.inject("spawn something").expect("injects");
        let events = agent.run_turn().await.expect("turn runs");
        let task_result = events.iter().find_map(|event| match &event.kind {
            EventKind::ToolResult {
                call_id,
                ok,
                tool_name,
                ..
            } if call_id == "c-task" => Some((*ok, tool_name.clone())),
            _ => None,
        });
        let (ok, tool_name) = task_result.expect("the task call produced a tool result");
        assert_eq!(tool_name.as_deref(), Some("task"));
        assert!(!ok, "the unregistered task tool fails as unknown");
        assert!(
            events.iter().all(|event| event.origin.is_none()),
            "zero subagent-originated events"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.kind, EventKind::ToolResult { ok: true, .. })),
            "no tool call succeeded beyond the scripted close"
        );
    }

    #[tokio::test]
    async fn test_minimal_excluded_tool_errors_as_unknown() {
        // Contract 206: web_fetch is excluded from the Minimal registry —
        // a call resolves to the unknown-tool error path with zero side
        // effects (nothing was fetched, nothing executed).
        let (dir, _guard) = temp_dir();
        let mut script = tool_turn(
            "c-fetch",
            "web_fetch",
            serde_json::json!({ "url": "https://example.invalid/page" }),
        );
        script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut agent = minimal_agent(&dir, script);
        agent.inject("fetch that").expect("injects");
        let events = agent.run_turn().await.expect("turn runs");
        let fetch_result = events.iter().find_map(|event| match &event.kind {
            EventKind::ToolResult {
                call_id,
                ok,
                tool_name,
                ..
            } if call_id == "c-fetch" => Some((*ok, tool_name.clone())),
            _ => None,
        });
        let (ok, tool_name) = fetch_result.expect("the web_fetch call produced a tool result");
        assert_eq!(tool_name.as_deref(), Some("web_fetch"));
        assert!(!ok, "the excluded tool errors as unknown");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.kind, EventKind::ToolResult { ok: true, .. })),
            "zero execution side effects"
        );
    }

    #[test]
    fn test_full_profile_prompt_and_tools_byte_identical() {
        // Contract 206 Full invariant, three faces over the same pre-minimal
        // baseline: (1) the composed prompt, (2) the tool listing pairs and
        // (3) the wire schema descriptions — the description the tool table
        // serves must equal the pinned pair text, proving the hint wrapper
        // never touches the Full face.
        let (dir, global, _guard) = full_baseline_fixture();
        let config = shadow_config::ConfigLoader::new(Arc::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()))
        .with_global_path(&global)
        .with_project_dir(&dir)
        .with_project_trust(true)
        .load()
        .expect("fixture config loads");

        let mut agent = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set")
            .clone();
        let today = agent.frozen_session_date().to_string();
        assert_eq!(
            normalize_full_baseline(&prompt, &dir, &today),
            include_str!("../tests/fixtures/full_baseline_prompt.txt"),
            "the composed Full prompt drifted"
        );

        let registry = builtin_registry();
        let pairs = shadow_core::prompt::registry_tool_pairs(&registry);
        assert_eq!(
            format!("{pairs:?}"),
            include_str!("../tests/fixtures/full_baseline_tools.txt").trim_end(),
            "the Full tool listing (names + descriptions, insertion order) drifted"
        );
        for (name, description) in &pairs {
            let tool = registry
                .get(name)
                .unwrap_or_else(|| panic!("pinned tool {name} resolves in the Full registry"));
            assert_eq!(
                tool.definition().description,
                *description,
                "the wire schema description for {name} matches the pinned pair"
            );
        }
    }

    // --- contract 207: discovery gates -------------------------------------

    /// The production segment of one CLI source file (everything before its
    /// test module) — the same split the structural guards use.
    fn production_of_207(file: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
        let source = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{file}: {e}"));
        source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&source)
            .to_owned()
    }

    /// Asserts the profile gate rides the wiring call: the text preceding the
    /// call site of `call` mentions `gate` within the same statement block. The
    /// call-site gate IS the spec's mechanism — this pins it against silent
    /// reordering (fmt-stable: the needle is the call expression, the window is
    /// the enclosing statement).
    ///
    /// `gate` is a parameter rather than a fixed `is_minimal` because after
    /// batch B17 phase 2 the three entries' gates live in one shared home,
    /// where each site reads `extension_gates_open(faces)` and that predicate in
    /// turn closes under Minimal. Asserting the expression keeps the guard
    /// pinned to the real mechanism instead of to one spelling of it.
    fn assert_call_gated_by_207(file: &str, call: &str, gate: &str) {
        let production = production_of_207(file);
        let pos = production
            .find(call)
            .unwrap_or_else(|| panic!("{file}: `{call}` call present"));
        // Byte-arithmetic window: snap the start down to a char boundary —
        // a fixed `pos - 400` can land inside a multi-byte UTF-8 char once
        // any edit shifts the surrounding comments (the panic this guard
        // itself must never trip).
        let mut start = pos.saturating_sub(400);
        while start > 0 && !production.is_char_boundary(start) {
            start -= 1;
        }
        assert!(
            production[start..pos].contains(gate),
            "{file}: `{call}` must sit behind the profile gate (contract 207)"
        );
    }

    /// The BODY of the entry point a file owns, so a "this entry must not
    /// wire X itself" assertion reads the entry rather than the file that also
    /// defines the shared helper. `anchor` is the entry's signature prefix.
    fn entry_body_207(file: &str, anchor: &str) -> String {
        let production = production_of_207(file);
        let start = production
            .find(anchor)
            .unwrap_or_else(|| panic!("{file}: `{anchor}` present"));
        let rest = &production[start..];
        rest[..rest.find("\n}\n").unwrap_or(rest.len())].to_owned()
    }

    /// Waits up to ~2s for `predicate` (background faces land
    /// asynchronously); returns its final value.
    fn wait_until_207(mut predicate: impl FnMut() -> bool) -> bool {
        for _ in 0..40 {
            if predicate() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        predicate()
    }

    #[test]
    fn test_minimal_short_circuits_instruction_discovery() {
        // Contract 207: Minimal closes the instruction-discovery face at the
        // assembly — the project walk and the InstructionLoader never run
        // (the 206 Minimal branch returns before both). Every discovery
        // layer is empty; the fixture text is provably discoverable under
        // Full (control).
        let (dir, _global, _guard) = full_baseline_fixture();
        let config = trusted_config(&dir);
        let mut agent = wired_agent(&dir);
        let layers = super::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Minimal,
        );
        assert_eq!(layers.user_instructions, "");
        assert_eq!(layers.project_context, "");
        assert_eq!(layers.skills, "");
        assert_eq!(layers.agents, "");
        assert_eq!(layers.memory, "");
        let prompt = agent.context_manager().system_prompt().expect("prompt set");
        assert!(!prompt.contains("baseline fixture project instruction line"));
        assert!(!prompt.contains("<project-context>"));
        let mut full = wired_agent(&dir);
        super::apply_project_instructions_with_globals(
            &mut full,
            Some(&config),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        let full_prompt = full
            .context_manager()
            .system_prompt()
            .expect("full prompt set");
        assert!(
            full_prompt.contains("baseline fixture project instruction line"),
            "control: the instruction fixture is discoverable under Full"
        );
    }

    #[test]
    fn test_minimal_disables_memory_pipeline() {
        // Contract 207: the whole memory pipeline is the `(None, _)`
        // disabled semantics — the store is never opened (no directory is
        // even created), the settings never resolve, the index never read,
        // and the existing memory files stay byte-identical. Full resolves
        // the same fixture to a live store + rendered layer (control).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            ".shadow/memory/user-prefs.md",
            "---\nname: user-prefs\ndescription: likes quiet\ntype: user\n---\nbody\n",
        );
        write_tree_file(
            &dir,
            ".shadow/memory/MEMORY.md",
            "- [user-prefs](user-prefs.md) — likes quiet\n",
        );
        write_tree_file(&dir, "shadow.toml", "[memory]\nenabled = true\n");
        let config = trusted_config(&dir);
        let before_index =
            std::fs::read_to_string(dir.join(".shadow/memory/MEMORY.md")).expect("index");
        let before_topic =
            std::fs::read_to_string(dir.join(".shadow/memory/user-prefs.md")).expect("topic");

        let mut agent = wired_agent(&dir);
        let (store, settings, layers) = super::apply_memory_instructions_for_profile(
            &mut agent,
            Some(&config),
            shadow_protocol::StartupProfile::Minimal,
        )
        .expect("minimal memory assembly");
        assert!(store.is_none(), "no store under Minimal");
        assert!(settings.is_none(), "no settings under Minimal");
        assert_eq!(layers.memory, "", "the index is never read");
        assert_eq!(
            std::fs::read_to_string(dir.join(".shadow/memory/MEMORY.md")).expect("index"),
            before_index,
            "the index is never rewritten"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(".shadow/memory/user-prefs.md")).expect("topic"),
            before_topic,
            "the topic file is never rewritten"
        );

        // A memory-less project: not even the store DIRECTORY is created.
        let (fresh, _fresh_guard) = temp_dir();
        write_tree_file(&fresh, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&fresh, "shadow.toml", "[memory]\nenabled = true\n");
        let fresh_config = trusted_config(&fresh);
        let mut fresh_agent = wired_agent(&fresh);
        let (fresh_store, _, _) = super::apply_memory_instructions_for_profile(
            &mut fresh_agent,
            Some(&fresh_config),
            shadow_protocol::StartupProfile::Minimal,
        )
        .expect("assembly");
        assert!(fresh_store.is_none());
        assert!(
            !fresh.join(".shadow").join("memory").exists(),
            "the store directory is never created under Minimal"
        );

        // Control (hermetic core): the same composition the Full branch
        // makes — the store resolves over the fixture root and the index
        // layer renders. (`open_memory_store` reads the process cwd; the
        // `_in` pure core is the same resolution with the root injected.)
        let (full_store, full_settings) =
            super::open_memory_store_in(Some(&config), &dir).expect("full memory resolution");
        assert!(full_store.is_some(), "control: Full resolves the store");
        assert!(
            full_settings.enabled,
            "control: the settings resolve enabled"
        );
        let assembly =
            shadow_core::memory::memory_layer_with_truncation(full_store.as_ref().expect("store"));
        assert!(
            assembly.layer.contains("user-prefs"),
            "control: the index layer renders: {}",
            assembly.layer
        );
    }

    #[tokio::test]
    async fn test_minimal_skips_agent_dirs_no_subagent() {
        // Contract 207: Minimal skips the agent directory sources — the
        // loader never runs, zero definitions load, zero warnings exist.
        // Derivation stays structurally impossible: `task` is outside the
        // Minimal core six, so a spawn request is the unknown-tool error.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            ".shadow/agents/local.md",
            "---\nname: local-only\ndescription: From the project\n---\nLocal body.\n",
        );
        let (specs, warnings) = super::discover_agent_specs_for_profile(
            &dir,
            None,
            true,
            shadow_protocol::StartupProfile::Minimal,
        );
        assert!(
            specs.iter().all(|spec| spec.name != "local-only"),
            "zero agent definitions load: {specs:?}"
        );
        assert!(
            warnings.is_empty(),
            "no discovery diagnostics exist: {warnings:?}"
        );
        let (full_specs, _) = super::discover_agent_specs_for_profile(
            &dir,
            None,
            true,
            shadow_protocol::StartupProfile::Full,
        );
        assert!(
            full_specs.iter().any(|spec| spec.name == "local-only"),
            "control: the trusted Full pass loads the same definition"
        );
        let mut script = tool_turn(
            "c-task",
            "task",
            serde_json::json!({ "description": "derive", "prompt": "derive" }),
        );
        script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut agent = minimal_agent(&dir, script);
        agent.inject("spawn something").expect("injects");
        let events = agent.run_turn().await.expect("turn runs");
        assert!(
            events.iter().any(|event| matches!(
                &event.kind,
                EventKind::ToolResult { call_id, ok, tool_name, .. }
                    if call_id == "c-task" && !*ok && tool_name.as_deref() == Some("task")
            )),
            "the task spawn request fails as an unknown tool: {events:?}"
        );
    }

    #[tokio::test]
    async fn test_minimal_hooks_disabled_all() {
        // Contract 207: the hook section still resolves (misconfiguration
        // keeps failing the startup), but the assembled registry is
        // hard-disabled — a `pre_tool_use` dispatch executes nothing. The
        // Full control proves the fixture hook really writes the marker.
        let (dir, _guard) = temp_dir();
        let marker = dir.join("hook-marker");
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        let global = dir.join("global-shadow.toml");
        std::fs::write(
            &global,
            format!(
                "[hooks.pre_tool_use]\ncommand = \"echo hooked >> {}\"\n",
                marker.display()
            ),
        )
        .expect("global hooks write");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global_path(&global)
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("config loads");
        let wired_context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));

        let mut script = tool_turn("c-echo", "bash", serde_json::json!({"command": "echo hi"}));
        script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut minimal = minimal_agent(&dir, script);
        super::apply_hooks_for_profile(
            &mut minimal,
            &wired_context,
            Some(&config),
            shadow_protocol::StartupProfile::Minimal,
            false,
            &[],
        )
        .expect("hooks assemble");
        minimal.inject("run the tool").expect("injects");
        minimal.run_turn().await.expect("turn runs");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !marker.exists(),
            "the disabled registry executes zero hooks"
        );

        let mut full_script =
            tool_turn("c-echo", "bash", serde_json::json!({"command": "echo hi"}));
        full_script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut full = minimal_agent(&dir, full_script);
        super::apply_hooks_for_profile(
            &mut full,
            &wired_context,
            Some(&config),
            shadow_protocol::StartupProfile::Full,
            false,
            &[],
        )
        .expect("hooks assemble");
        full.inject("run the tool").expect("injects");
        full.run_turn().await.expect("turn runs");
        assert!(
            wait_until_207(|| marker.exists()),
            "control: the Full registry really runs the hook"
        );
    }

    /// Test hook callable: records every context document it receives and
    /// always answers with a blocking announcement.
    struct RecordingHookCallable(Arc<std::sync::Mutex<Vec<String>>>);

    impl shadow_hooks::HookCallable for RecordingHookCallable {
        fn call(&self, context_json: &str) -> Result<shadow_hooks::HookCallableOutcome, String> {
            self.0
                .lock()
                .expect("recorder lock")
                .push(context_json.to_owned());
            Ok(shadow_hooks::HookCallableOutcome {
                exit_code: 2,
                stdout: r#"{"decision":"block","reason":"lua-hook-fired"}"#.to_owned(),
            })
        }
    }

    #[tokio::test]
    async fn test_lua_only_hook_arms_the_runner_without_config_hooks() {
        // REQ-SHADOW-043 regression (code-quality plugin smoke, 2026-10-16):
        // the apply face short-circuited on an empty `[hooks.*]` section, so
        // a project shipping ONLY a lua hook never armed the runner and the
        // validated specs stayed dead on every face that shares this body.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        let global = dir.join("global-shadow.toml");
        std::fs::write(&global, "name = \"hookless\"\n").expect("global config writes");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global_path(&global)
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("config loads");
        let wired_context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
        let spec = shadow_hooks::HookSpec::new(
            shadow_hooks::HookEvent::PostToolUse,
            shadow_hooks::HookCommand::Lua(Arc::new(RecordingHookCallable(Arc::clone(&recorded)))),
        );
        let mut script = tool_turn("c-echo", "bash", serde_json::json!({"command": "echo hi"}));
        script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut agent = minimal_agent(&dir, script);
        super::apply_hooks_for_profile(
            &mut agent,
            &wired_context,
            Some(&config),
            shadow_protocol::StartupProfile::Full,
            false,
            &[spec],
        )
        .expect("hooks assemble");
        agent.inject("run the tool").expect("injects");
        agent.run_turn().await.expect("turn runs");
        let calls = recorded.lock().expect("recorder lock");
        assert_eq!(
            calls.len(),
            1,
            "the lua hook fires for the bash tool result: {calls:?}"
        );
        assert!(
            calls[0].contains("\"event\":\"post_tool_use\""),
            "the context document rides: {}",
            calls[0]
        );
        // The pre-face capture replays onto the post face: a claude-code
        // PostToolUse hook reads tool_input (the code-quality gate reads
        // `tool_input.path`), so the bash arguments must be in the document.
        assert!(
            calls[0].contains("\"tool_input\":{\"command\":\"echo hi\"}"),
            "the captured input replays by call id: {}",
            calls[0]
        );
    }

    #[tokio::test]
    async fn test_minimal_skips_mcp_wiring() {
        // Contract 207: the background wiring wrapper returns the empty
        // wiring WITHOUT calling `start_mcp_background_wiring` — no
        // declaration read, no handshake spawn, no reserved registration,
        // no prompt recomposition. The Full control spawns the declared
        // server process (the marker proves the spawn).
        let (dir, _guard) = temp_dir();
        let marker = dir.join("mcp-spawn-marker");
        // The declaration rides the GLOBAL layer: the `[mcp.servers]`
        // subtree is an execution-surface family, so the project layer is
        // stripped unconditionally (the same discipline the lsp tests
        // document). `command` is argv[0] and `args` completes the argv.
        let global = toml::from_str::<toml::Table>(&format!(
            "[mcp.servers.spawner]\ncommand = \"sh\"\nargs = [\"-c\", \"touch {}\"]\n",
            marker.display()
        ))
        .expect("global toml parses");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("loads config");
        let registry = Arc::new(builtin_registry());
        let wiring = super::mcp_background_wiring_for_profile(
            &registry,
            Some(&config),
            shadow_protocol::StartupProfile::Minimal,
        );
        assert!(wiring.servers.is_empty(), "no declarations even resolve");
        assert!(wiring.outcomes.is_none(), "no handshake task exists");
        assert!(wiring.reserved.is_empty(), "no catalog reservations");
        assert!(wiring.layers.is_none(), "no prompt recomposition rides");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!marker.exists(), "zero MCP processes spawn");
        let full_wiring = super::mcp_background_wiring_for_profile(
            &registry,
            Some(&config),
            shadow_protocol::StartupProfile::Full,
        );
        let handle = full_wiring
            .outcomes
            .expect("control: Full starts the background handshakes");
        let outcomes = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
            .await
            .expect("the handshake task finishes")
            .expect("the handshake task joins");
        assert_eq!(
            outcomes.len(),
            1,
            "control: one handshake ran per declared server"
        );
    }

    /// The cache-prefix guard (batch B17 phase 2).
    ///
    /// `ToolRegistry` is an `IndexMap`, so the provider's `tools` array is
    /// emitted in REGISTRATION order — reordering two registrations moves the
    /// cache prefix (AGENTS.md red line, contract 006 §7.1). The extension stage
    /// now has one home for four entries, which makes an accidental reorder a
    /// one-line edit away. This pins each sequence by BYTE POSITION of the
    /// registration calls, in the order the entries shipped with:
    ///
    /// - `wire_interactive`: web → LSP → background MCP start → Lua
    /// - `wire_headless`:    web → awaited MCP → LSP → Lua
    ///
    /// The two differ on purpose (committed behavior, not a cleanup target).
    #[test]
    fn test_extension_registration_order_is_pinned() {
        let production = production_of_207("assembly/extensions.rs");
        let offsets = |body: &str, needles: &[&str]| -> Vec<usize> {
            needles
                .iter()
                .map(|needle| {
                    body.find(needle)
                        .unwrap_or_else(|| panic!("`{needle}` present in the extension stage"))
                })
                .collect()
        };
        let assert_ordered = |label: &str, body: &str, needles: &[&str]| {
            let positions = offsets(body, needles);
            assert!(
                positions.windows(2).all(|pair| pair[0] < pair[1]),
                "{label}: registration order must be {needles:?} — got positions {positions:?} \
                 (the tool table is an IndexMap, so this IS the wire byte order)"
            );
        };

        let interactive_start = production
            .find("pub(crate) async fn wire_interactive(")
            .expect("wire_interactive present");
        let interactive_end = production[interactive_start..]
            .find("\n/// Wires a one-shot entry's extensions")
            .map_or(production.len(), |offset| interactive_start + offset);
        assert_ordered(
            "wire_interactive",
            &production[interactive_start..interactive_end],
            &[
                "register_web_tools(&mut registry, &context, faces);",
                "wire_lsp(&registry, context, faces)",
                "crate::run::mcp_background_wiring_for_profile(",
                "wire_lua(&mut registry, faces).await",
            ],
        );

        let headless_start = production
            .find("pub(crate) async fn wire_headless(")
            .expect("wire_headless present");
        let headless_end = production[headless_start..]
            .find("\n/// Contract 156 / 206 / 207")
            .map_or(production.len(), |offset| headless_start + offset);
        assert_ordered(
            "wire_headless",
            &production[headless_start..headless_end],
            &[
                "register_web_tools(&mut registry, &context, faces);",
                "crate::run::wire_mcp_into_registry(",
                "wire_lsp(&registry, context, faces)",
                "wire_lua(&mut registry, faces).await",
            ],
        );
    }

    #[test]
    fn test_minimal_skips_lsp_faces() {
        // Contract 207: Minimal attaches neither LSP face. The behavioral
        // control proves the fixture really registers the route tool under
        // Full; the structural arms pin the call-site gates in all three
        // entry files (the gate IS the spec's mechanism — a reordering that
        // drops it goes red here).
        // The declaration rides the GLOBAL layer (the same injected-table
        // shape the contract-203 tests use): `lsp.servers` is stripped from
        // the project tier.
        let global = toml::from_str::<toml::Table>(
            "[lsp.servers.fake]\ncommand = \"definitely-not-a-binary-207\"\n[lsp.servers.fake.extension_to_language]\nrs = \"rust\"\n",
        )
        .expect("parses global lsp table");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("config loads");
        let full_registry = builtin_registry();
        let manager = super::wire_lsp_into_registry(&full_registry, Some(&config));
        assert!(manager.is_some(), "control: Full constructs the manager");
        assert!(
            full_registry.get("lsp").is_some(),
            "control: the lsp route tool registers under Full"
        );
        let minimal_registry = shadow_core::builtin::minimal_core_registry();
        assert!(
            minimal_registry.get("lsp").is_none(),
            "the Minimal registry carries no lsp route"
        );
        // Batch B17 phase 2: the three entries' LSP gate now lives in ONE
        // shared home — `assembly/extensions.rs` — so the gate is asserted
        // there (once) instead of once per entry copy. The two helper calls
        // must stay behind `extension_gates_open`, and that predicate must
        // still close under the Minimal profile for the honoring entries.
        assert_call_gated_by_207(
            "assembly/extensions.rs",
            "crate::run::wire_lsp_into_registry(registry, faces.config)",
            "extension_gates_open(faces)",
        );
        assert_call_gated_by_207(
            "assembly/extensions.rs",
            "crate::run::attach_lsp_faces(context, lsp_manager.as_ref())",
            "extension_gates_open(faces)",
        );
        // Contract 207 closure, and the shape that keeps it true for every
        // entry: the gate reads the PROFILE and nothing else. An entry-keyed
        // variant (the removed `MinimalGate` enum, whose `rpc` arm returned
        // `true` unconditionally) is what let one face drift out of the
        // contract for two releases, so the absence of any such knob is
        // asserted, not just the presence of the predicate.
        let extensions = production_of_207("assembly/extensions.rs");
        assert!(
            extensions.contains("fn extension_gates_open(faces: &ExtensionFaces<'_>) -> bool {\n    !faces.profile.is_minimal()\n}"),
            "the extension gate must be the profile predicate ALONE"
        );
        assert!(
            !extensions.contains("enum MinimalGate"),
            "no per-entry gate knob may exist — every entry closes under Minimal"
        );
        // No entry may bypass the shared home with its own LSP wiring. Asserted
        // on each entry's BODY (the files still define the shared helpers, and
        // `run.rs` defines all of them for the others).
        for (file, anchor) in [
            ("run.rs", "pub async fn run("),
            ("rpc.rs", "pub async fn run("),
            ("serve.rs", "async fn assemble_driver("),
            ("assembly/mod.rs", "pub(crate) async fn build_agent("),
        ] {
            let body = entry_body_207(file, anchor);
            assert!(
                !body.contains("wire_lsp_into_registry("),
                "{file} must wire LSP through the shared extension stage"
            );
            assert!(
                !body.contains("attach_lsp_faces("),
                "{file} must attach the LSP faces through the shared extension stage"
            );
        }
    }

    #[test]
    fn test_production_flag_reader_in_catalogue() {
        // Contract 221 (the read-side guard): the production read literal
        // must stay a catalogue name — a roll-off that strands the reader
        // turns this red next to the source-grep guard.
        assert!(
            shadow_flags::FlagRegistry::builtin()
                .get("experimental_lua")
                .is_some(),
            "the production reader's flag must stay in the catalogue"
        );
    }

    #[test]
    fn test_production_flag_readers_sit_on_wired_ledger() {
        // Contract 221 revision (the reverse ledger direction): every flag
        // literal the production tree reads must sit on shadow-flags'
        // `WIRED_FLAGS` ledger, and the ledger must not name a dead reader —
        // both directions as one set equality. A reader wired without a
        // ledger entry renders a false `not yet wired`; a ledger entry whose
        // consumer rolled off leaves dead annotation behind. The scan is the
        // literal-reader family over the WHOLE workspace production tree
        // (review NF-4, batch 4b: the old walk covered only this crate's
        // flat src/, so a flag literal read in any other crate escaped the
        // ledger). Test segments are cut off by the same `#[cfg(test)]`
        // split the 207 guards use, and `tests.rs`-named files are skipped
        // like the platform single-source guard does; the `/experimental`
        // command face reads the catalogue by runtime name and needs no
        // ledger entry.
        let crates_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut readers = std::collections::BTreeSet::new();
        let mut stack = vec![crates_root];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let is_src_rs = path
                    .components()
                    .any(|component| component.as_os_str() == "src")
                    && path.extension().is_some_and(|ext| ext == "rs");
                let is_test_module = path.file_name().is_some_and(|name| name == "tests.rs");
                if !is_src_rs || is_test_module {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                let file = path.to_string_lossy();
                for needle in ["is_enabled(\"", "is_enabled_at(\""] {
                    let mut from = 0;
                    while let Some(found) = production[from..].find(needle) {
                        let start = from + found + needle.len();
                        let rest = &production[start..];
                        let end = rest
                            .find('"')
                            .unwrap_or_else(|| panic!("{file}: unterminated flag literal"));
                        readers.insert(rest[..end].to_owned());
                        from = start + end;
                    }
                }
            }
        }
        let wired: std::collections::BTreeSet<String> = shadow_flags::WIRED_FLAGS
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .collect();
        assert_eq!(
            readers, wired,
            "the production literal readers and the wired ledger must coincide"
        );
    }

    #[test]
    fn test_flag_flip_preserves_request_bytes_221() {
        test_flag_flip_preserves_request_bytes();
    }

    #[tokio::test]
    async fn test_flag_flip_preserves_request_bytes() {
        // Contract 221 (the 024 latch anchor): a runtime flag flip between
        // turns never changes the next request's bytes — the values live
        // out-of-band and nothing in the request path reads them. The flip
        // rides the production command face; the control run pins the
        // harness itself, so a red here means flag values leaked into the
        // request composition. The proof's boundary is honest: the harness
        // under test holds no flag state, so this anchors the out-of-band
        // flip path — the read-side ledger is pinned separately by the
        // wired-ledger guards (test_production_flag_readers_sit_on_wired_ledger).
        async fn two_turn_bodies(
            flip: Option<&shadow_flags::FlagState>,
        ) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
            // Verbose, not Trace: the guard compares the serialized REQUEST
            // BYTES. At `trace` the row carries only model / message / tool
            // COUNTS, so a flag that altered a message body or a tool
            // description while leaving the counts untouched compared equal
            // and slipped through.
            let rows = std::sync::Arc::new(shadow_debug::CollectingSink::new(
                shadow_debug::DebugLevel::Verbose,
            ));
            let sink: shadow_provider::DebugSink =
                std::sync::Arc::clone(&rows) as shadow_provider::DebugSink;
            let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let snapshot = std::sync::Arc::clone(&rows);
            let provider = Arc::new(
                ScriptedProvider::new(
                    "deepseek-v4-flash",
                    vec![
                        vec![shadow_provider::ProviderChunk::Text {
                            text: "first".to_owned(),
                        }],
                        vec![shadow_provider::ProviderChunk::Text {
                            text: "second".to_owned(),
                        }],
                    ],
                )
                .with_debug_sink(sink),
            );
            let registry = Arc::new(builtin_registry());
            let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
            let mut agent = AgentLoop::new(provider, registry, context);
            agent.inject("one").expect("injects");
            agent.run_turn().await.expect("first turn");
            if let Some(flags) = flip {
                // The flip rides the production command face, not the raw
                // setter — the same path an operator's `/experimental`
                // toggle takes.
                shadow_flags::ExperimentalCommand::apply(
                    flags,
                    "beta-parallel-orchestrator",
                    true,
                    chrono::Utc::now(),
                )
                .expect("flips");
            }
            agent.inject("two").expect("injects");
            agent.run_turn().await.expect("second turn");
            let collected: Vec<String> = snapshot
                .rows()
                .into_iter()
                .filter(|row| row.message().starts_with("request "))
                .map(|row| row.message().to_owned())
                .collect();
            *bodies.lock().expect("bodies lock") = collected;
            bodies
        }
        let flags = shadow_flags::FlagState::from_overrides(Vec::<(String, bool)>::new());
        let flipped = two_turn_bodies(Some(&flags)).await;
        let control = two_turn_bodies(None).await;
        let flipped = flipped.lock().expect("bodies lock").clone();
        let control = control.lock().expect("bodies lock").clone();
        assert_eq!(flipped.len(), 2, "exactly the two scripted requests");
        assert_eq!(flipped, control, "the flip never changes request bytes");
        assert!(
            !flipped[1].contains("beta-parallel-orchestrator"),
            "the flag surface stays out of the request entirely"
        );
    }

    #[tokio::test]
    async fn test_flag_flip_reaches_production_assembly() {
        // Contract 221 批2修订 (third-party review flags NF-1, user
        // decision = a): the latch guard is an END-TO-END face — the flag
        // state rides the PRODUCTION wiring (`wire_lua_into_registry_
        // with_global_dir`, the same read the operator's flip controls) and
        // the flip rides the production command face. The old test's
        // AgentLoop held no flag state, so its byte comparison had no
        // failure path; this one fails when the assembly ignores flags.
        let (home, _home_guard) = temp_dir();
        let (project, _project_guard) = temp_dir();
        let global_lua = home.join(".shadow").join("lua");
        std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
        std::fs::create_dir_all(global_lua.join("sysinfo")).expect("module dir creates");
        std::fs::write(
            global_lua.join("sysinfo").join("init.lua"),
            r#"shadow.register_tool(
    "flag_e2e_tool",
    "Flags reach the assembly",
    { type = "object", properties = {} },
    function() return "ok" end
)
"#,
        )
        .expect("script writes");
        std::fs::create_dir_all(project.join(".shadow").join("lua")).expect("empty project dir");
        let config = lua_fixture_config(&project, &home, true);
        // OFF: the production assembly admits no lua tool.
        let flags_off = flag_state_from(None).expect("default flags");
        let mut registry_off = builtin_registry();
        wire_lua_into_registry_with_global_dir(
            &mut registry_off,
            &flags_off,
            Some(&config),
            &project,
            Some(global_lua.clone()),
        )
        .await
        .expect("loads");
        assert!(
            !registry_off
                .names()
                .iter()
                .any(|name| name == "flag_e2e_tool"),
            "flag OFF: the lua tool never registers"
        );
        // ON: the flip rides the production command face (`/experimental
        // experimental_lua on`).
        let flags_on = flag_state_from(None).expect("default flags");
        shadow_flags::ExperimentalCommand::apply(
            &flags_on,
            "experimental_lua",
            true,
            chrono::Utc::now(),
        )
        .expect("flips via the production command face");
        let mut registry_on = builtin_registry();
        wire_lua_into_registry_with_global_dir(
            &mut registry_on,
            &flags_on,
            Some(&config),
            &project,
            Some(global_lua.clone()),
        )
        .await
        .expect("loads");
        assert!(
            registry_on
                .names()
                .iter()
                .any(|name| name == "flag_e2e_tool"),
            "flag ON (via the command face): the tool registers"
        );
    }

    #[tokio::test]
    async fn test_flag_flip_byte_guard_positive_control() {
        // Contract 221 批2修订 positive control: the byte-comparison guard
        // CAN go red — a composition that genuinely depends on the flag
        // value (the lua tool's schema joins the tool listing, a
        // request-prefix face) produces DIFFERENT request bytes between
        // the flip and control runs. This kills the old test's tautology:
        // the comparison mechanism is proven sensitive end to end.
        async fn two_turn_bodies_with_flags(flip: bool) -> Vec<String> {
            // Verbose: the positive control compares real request bytes, so
            // the body must be in the row (see the tautology guard above).
            let rows = std::sync::Arc::new(shadow_debug::CollectingSink::new(
                shadow_debug::DebugLevel::Verbose,
            ));
            let sink: shadow_provider::DebugSink =
                std::sync::Arc::clone(&rows) as shadow_provider::DebugSink;
            let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let snapshot = std::sync::Arc::clone(&rows);
            let provider = Arc::new(
                ScriptedProvider::new(
                    "deepseek-v4-flash",
                    vec![
                        vec![shadow_provider::ProviderChunk::Text {
                            text: "first".to_owned(),
                        }],
                        vec![shadow_provider::ProviderChunk::Text {
                            text: "second".to_owned(),
                        }],
                    ],
                )
                .with_debug_sink(sink),
            );
            // The fixture "leak" shape: when `flip` is set, the
            // experimental lua channel arms through the PRODUCTION wiring
            // (flag state + config + the global script) BEFORE the loop
            // assembles — the tool schema joins the tool-table prefix, so
            // the SECOND turn's request bytes differ from the control.
            // This is the leak shape the latch guard exists to catch, and
            // here it IS caught.
            let registry = if flip {
                let (home, _home_guard) = temp_dir();
                let (project, _project_guard) = temp_dir();
                let global_lua = home.join(".shadow").join("lua");
                std::fs::create_dir_all(&global_lua).expect("global lua dir creates");
                std::fs::create_dir_all(global_lua.join("leak")).expect("module dir creates");
                std::fs::write(
                    global_lua.join("leak").join("init.lua"),
                    r#"shadow.register_tool(
    "leak_probe",
    "A flag-driven composition probe",
    { type = "object", properties = {} },
    function() return "leak" end
)
"#,
                )
                .expect("script writes");
                std::fs::create_dir_all(project.join(".shadow").join("lua"))
                    .expect("empty project dir");
                let config = lua_fixture_config(&project, &home, true);
                let flags = flag_state_from(None).expect("default flags");
                shadow_flags::ExperimentalCommand::apply(
                    &flags,
                    "experimental_lua",
                    true,
                    chrono::Utc::now(),
                )
                .expect("flips");
                let mut registry = builtin_registry();
                futures::executor::block_on(wire_lua_into_registry_with_global_dir(
                    &mut registry,
                    &flags,
                    Some(&config),
                    &project,
                    Some(global_lua.clone()),
                ))
                .expect("the leaky wiring loads");
                assert!(
                    registry.names().iter().any(|name| name == "leak_probe"),
                    "the leak fixture really registers the probe tool"
                );
                registry
            } else {
                builtin_registry()
            };
            let registry = Arc::new(registry);
            let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
            let mut agent = AgentLoop::new(provider, registry, context);
            agent.inject("one").expect("injects");
            agent.run_turn().await.expect("first turn");
            agent.inject("two").expect("injects");
            agent.run_turn().await.expect("second turn");
            let collected: Vec<String> = snapshot
                .rows()
                .into_iter()
                .filter(|row| row.message().starts_with("request "))
                .map(|row| row.message().to_owned())
                .collect();
            *bodies.lock().expect("bodies lock") = collected;
            bodies.lock().expect("bodies lock").clone()
        }
        let leaky = two_turn_bodies_with_flags(true).await;
        let control = two_turn_bodies_with_flags(false).await;
        assert_eq!(leaky.len(), 2);
        assert_ne!(
            leaky, control,
            "the positive control proves the byte comparison detects real flag-driven composition"
        );
    }

    #[tokio::test]
    async fn test_minimal_treats_experimental_lua_off() {
        // Contract 207: Minimal treats the experimental Lua channel as off —
        // the assembly never calls the wiring. The Full control proves the
        // fixture really registers; the structural arms pin the call-site
        // gates in all three entry files.
        let (dir, _guard) = temp_dir();
        write_tree_file(
            &dir,
            ".shadow/lua/greeter/init.lua",
            r#"shadow.register_tool(
    "session_greeter",
    "Greets from a script",
    { type = "object", properties = { who = { type = "string" } } },
    function(args) return "hi " .. args.who end
)
"#,
        );
        write_tree_file(
            &dir,
            "shadow.toml",
            "[flags]\nexperimental_lua = true\n\n[lua]\nenabled = true\n",
        );
        let config = trusted_config(&dir);
        let flags = super::flag_state_from(Some(&config)).expect("flags resolve");
        let mut full_registry = builtin_registry();
        super::wire_lua_into_registry(&mut full_registry, &flags, Some(&config), &dir)
            .await
            .expect("loads");
        assert!(
            full_registry.get("session_greeter").is_some(),
            "control: the channel registers under Full"
        );
        // Batch B17 phase 2: the Lua gate moved into the shared home with the
        // rest of the extension stage, so the gate is asserted once there. Both
        // the flag resolution and the wire ride the same predicate.
        assert_call_gated_by_207(
            "assembly/extensions.rs",
            "crate::run::wire_lua_into_registry(registry, &flags, faces.config, faces.cwd)",
            "extension_gates_open(faces)",
        );
        assert_call_gated_by_207(
            "assembly/extensions.rs",
            "crate::run::flag_state_from(faces.config)?",
            "extension_gates_open(faces)",
        );
        // Contract 207 review fix: the flag state is an input of the Lua
        // channel alone — under Minimal it is neither computed nor validated.
        // No entry may resolve it outside the shared stage (asserted on each
        // entry's body; `run.rs` still defines the helper itself).
        for (file, anchor) in [
            ("run.rs", "pub async fn run("),
            ("rpc.rs", "pub async fn run("),
            ("serve.rs", "async fn assemble_driver("),
            ("assembly/mod.rs", "pub(crate) async fn build_agent("),
        ] {
            let body = entry_body_207(file, anchor);
            assert!(
                !body.contains("flag_state_from("),
                "{file} must resolve the flag state through the shared extension stage"
            );
            assert!(
                !body.contains("wire_lua_into_registry("),
                "{file} must wire Lua through the shared extension stage"
            );
        }
    }

    #[test]
    fn test_minimal_skips_keyring_env_chain_works() {
        // Contract 207: the env leg of the credential chain is untouched —
        // a Minimal assembly with the conventional env var resolves the key
        // exactly like Full.
        let var = "SHADOWTEST207_API_KEY";
        // SAFETY: single-threaded test; the unique variable name is restored
        // (removed) right after both resolutions.
        unsafe { std::env::set_var(var, "sk-minimal-env-207") };
        let minimal = super::resolve_provider_key_for_profile(
            None,
            "shadowtest207",
            shadow_protocol::StartupProfile::Minimal,
        )
        .expect("minimal resolves");
        let full = super::resolve_provider_key_for_profile(
            None,
            "shadowtest207",
            shadow_protocol::StartupProfile::Full,
        )
        .expect("full resolves");
        // SAFETY: single-threaded test; the unique variable name must not
        // leak into any other test's resolution.
        unsafe { std::env::remove_var(var) };
        assert_eq!(
            minimal.map(|secret| secret.expose().to_owned()),
            Some("sk-minimal-env-207".to_owned()),
            "the env credential resolves under Minimal"
        );
        assert_eq!(
            full.map(|secret| secret.expose().to_owned()),
            Some("sk-minimal-env-207".to_owned()),
            "control: the same chain under Full"
        );
    }

    #[test]
    fn test_minimal_missing_credentials_error_explicit() {
        // Contract 207 (review 2026-09-25 PR-1 revision): with env and config
        // key both absent, Minimal fails the assembly with the explicit
        // credential error at startup (the retired OS-keyring leg is no
        // longer named), while Full keeps its deferred Ok(None).
        let var = "SHADOWTEST207B_API_KEY";
        // SAFETY: single-threaded test; the unique variable name must not
        // leak into any other test's resolution.
        unsafe { std::env::remove_var(var) };
        let error = super::resolve_provider_key_for_profile(
            None,
            "shadowtest207b",
            shadow_protocol::StartupProfile::Minimal,
        )
        .expect_err("the missing credential errors under Minimal");
        assert!(
            error.contains("minimal profile reports the missing credential"),
            "the error names the startup-report face: {error}"
        );
        assert!(
            !error.contains("keyring"),
            "the retired keyring leg is not referenced: {error}"
        );
        assert!(
            error.contains("SHADOWTEST207B_API_KEY"),
            "the error names the env leg it did consult: {error}"
        );
        let full = super::resolve_provider_key_for_profile(
            None,
            "shadowtest207b",
            shadow_protocol::StartupProfile::Full,
        )
        .expect("full keeps the deferred face");
        assert!(full.is_none(), "control: Full defers to request time");
    }

    #[test]
    fn test_keyring_credential_source_errors_in_both_profiles() {
        // Review 2026-09-25 PR-1: the OS-keyring source is retired — a
        // configured keyring credential source is an explicit assembly error
        // under BOTH profiles, never a silent env fallback or a misleading
        // feature-gate message.
        let (dir, _guard) = temp_dir();
        // The keyring source key is a security key, so it must come from a
        // trusted layer (the project would be stripped); the global layer
        // sets it here.
        let global = toml::from_str("[provider.shadowtest207c]\nkeyring = \"shadow/ctx\"\n")
            .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .with_project_dir(&dir)
            .load()
            .expect("loads merged config");
        // SAFETY: single-threaded test; the unique variable name must not
        // leak into any other test's resolution.
        unsafe { std::env::remove_var("SHADOWTEST207C_API_KEY") };
        for profile in [
            shadow_protocol::StartupProfile::Minimal,
            shadow_protocol::StartupProfile::Full,
        ] {
            let error =
                super::resolve_provider_key_for_profile(Some(&config), "shadowtest207c", profile)
                    .expect_err("the keyring source errors");
            assert!(
                error.contains("the OS keyring credential source is retired"),
                "the error names the retirement: {error}"
            );
        }
    }

    #[tokio::test]
    async fn test_minimal_skips_background_prefetch() {
        // Contract 207: zero background prefetch tasks. (1) The hot-reload
        // watcher wrapper returns before the thread spawn — no trace ever
        // fires even across a config change; the Full control delivers the
        // trace. (2) The title wrapper issues zero side-channel requests —
        // the session keeps its id-first naming; the Full control records
        // the auto title.
        let (dir, guard) = temp_dir();
        let _ = &guard;
        let config_path = dir.join("shadow.toml");
        std::fs::write(&config_path, "model = \"gpt-5\"\n").expect("baseline writes");
        let minimal_sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
            shadow_debug::DebugLevel::Trace,
        ));
        super::spawn_config_reload_debug_watcher_for_profile(
            dir.clone(),
            std::sync::Arc::clone(&minimal_sink) as shadow_debug::SinkHandle,
            shadow_protocol::StartupProfile::Minimal,
        );
        std::fs::write(&config_path, "model = \"gpt-6\"\n").expect("change writes");
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(900);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(minimal_sink.len(), 0, "the Minimal watcher never starts");
        let control_sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
            shadow_debug::DebugLevel::Trace,
        ));
        super::spawn_config_reload_debug_watcher_for_profile(
            dir.clone(),
            std::sync::Arc::clone(&control_sink) as shadow_debug::SinkHandle,
            shadow_protocol::StartupProfile::Full,
        );
        std::thread::sleep(std::time::Duration::from_millis(1200));
        std::fs::write(&config_path, "model = \"gpt-7\"\n").expect("second change");
        let mut saw_reload = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if control_sink
                .rows()
                .iter()
                .any(|row| row.message().contains("gpt-7"))
            {
                saw_reload = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(saw_reload, "control: the Full watcher delivers the trace");

        // Title arm: a fresh session under Minimal earns no side-channel
        // request; the Full control records the auto title event.
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let title_provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "Fixture Title".to_owned(),
            }]],
        ));
        let minimal_session = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("minimal session creates");
        super::maybe_auto_title_for_profile(
            title_provider,
            store.clone(),
            minimal_session.clone(),
            "conversation tail".to_owned(),
            shadow_protocol::StartupProfile::Minimal,
        )
        .await;
        assert_eq!(
            store.session_title(&minimal_session).ok().flatten(),
            None,
            "zero side-channel requests: no title lands"
        );
        let full_title_provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "Fixture Title".to_owned(),
            }]],
        ));
        let full_session = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("full session creates");
        super::maybe_auto_title_for_profile(
            full_title_provider,
            store.clone(),
            full_session.clone(),
            "conversation tail".to_owned(),
            shadow_protocol::StartupProfile::Full,
        )
        .await;
        assert_eq!(
            store
                .session_title(&full_session)
                .ok()
                .flatten()
                .map(|title| title.title),
            Some("Fixture Title".to_owned()),
            "control: the Full arm records the auto title"
        );
    }

    #[tokio::test]
    async fn test_minimal_compact_works() {
        // Contract 207: the compaction family is fully retained — the
        // explicit round runs over a Minimal session and persists the 027
        // summary through the same path it always did.
        let (dir, _guard) = temp_dir();
        let mut agent = minimal_agent(&dir, Vec::new());
        // Compressible history: the same shape the existing compact tests
        // use (enough verbatim volume that the 20k-token keep budget cannot
        // retain every message).
        agent.restore_messages(
            (0..40)
                .map(|i| {
                    shadow_provider::ChatMessage::text(
                        if i % 2 == 0 { "user" } else { "assistant" },
                        format!("message {i} {}", "filler ".repeat(2_000)),
                    )
                })
                .collect(),
        );
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            128_000,
            shadow_core::context::ContextBudget::TEST_MAX_OUTPUT_TOKENS,
        );
        let before_len = agent.messages().len();
        let events = agent
            .compact_session(
                &compactor,
                &shadow_core::compaction::FileState::default(),
                None,
                None,
                None,
            )
            .await
            .expect("the explicit compaction round runs");
        assert!(!events.is_empty(), "the round emits its event pair");
        let after = agent.messages();
        assert!(
            after.len() < before_len,
            "the conversation is replaced by the compacted result"
        );
        assert!(
            after.iter().any(|message| message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("compacted session summary"))),
            "the 027 summary message heads the rebuilt conversation"
        );
    }

    #[tokio::test]
    async fn test_post_compact_reassembly_keeps_minimal() {
        // Contract 207: the post-compaction recomposition consumes the
        // session profile — the system prompt stays the baseline-minimal
        // three-part form byte-for-byte, and no discoverer text appears.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, "AGENTS.md", "post-compact discovery probe\n");
        write_tree_file(&dir, "shadow.toml", "[memory]\nenabled = true\n");
        let config = trusted_config(&dir);
        let mut agent = minimal_agent(&dir, Vec::new());
        super::apply_memory_instructions_for_profile(
            &mut agent,
            Some(&config),
            shadow_protocol::StartupProfile::Minimal,
        )
        .expect("minimal assembly");
        let before = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set")
            .clone();
        assert!(before.contains("You are shadow, a fast, lightweight coding agent"));
        agent.restore_messages(
            (0..40)
                .map(|i| {
                    shadow_provider::ChatMessage::text(
                        if i % 2 == 0 { "user" } else { "assistant" },
                        format!("message {i} {}", "filler ".repeat(2_000)),
                    )
                })
                .collect(),
        );
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            128_000,
            shadow_core::context::ContextBudget::TEST_MAX_OUTPUT_TOKENS,
        );
        agent
            .compact_session(
                &compactor,
                &shadow_core::compaction::FileState::default(),
                None,
                None,
                None,
            )
            .await
            .expect("the compaction round runs");
        let after = agent
            .context_manager()
            .system_prompt()
            .expect("prompt set")
            .clone();
        assert_eq!(
            after, before,
            "the recomposed prefix keeps the Minimal form"
        );
        for marker in [
            "<project-context>",
            "<memory>",
            "<available_skills>",
            "<available_agents>",
            "post-compact discovery probe",
        ] {
            assert!(!after.contains(marker), "zero discovery text: {marker}");
        }
    }

    #[test]
    fn test_minimal_trusted_equals_untrusted_layers() {
        // Contract 207: the same trusted fixture assembled as Minimal and as
        // untrusted Full — both discovery-layer sets are the empty text (the
        // trust gate and the profile gate close the same faces).
        let (dir, _global, _guard) = full_baseline_fixture();
        let trusted = trusted_config(&dir);
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .load()
            .expect("untrusted config loads");
        let mut minimal = wired_agent(&dir);
        let minimal_layers = super::apply_project_instructions_with_globals(
            &mut minimal,
            Some(&trusted),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Minimal,
        );
        let mut full_untrusted = wired_agent(&dir);
        let full_layers = super::apply_project_instructions_with_globals(
            &mut full_untrusted,
            Some(&untrusted),
            Some(dir.join("global")),
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        for (name, minimal_text, full_text) in [
            (
                "user_instructions",
                &minimal_layers.user_instructions,
                &full_layers.user_instructions,
            ),
            (
                "project_context",
                &minimal_layers.project_context,
                &full_layers.project_context,
            ),
            ("skills", &minimal_layers.skills, &full_layers.skills),
            ("agents", &minimal_layers.agents, &full_layers.agents),
        ] {
            assert_eq!(minimal_text, "", "Minimal {name} layer is empty");
            assert_eq!(full_text, "", "untrusted Full {name} layer is empty");
        }
        assert!(
            !full_layers.user_instructions.contains("baseline fixture"),
            "the untrusted gate strips the project instruction tier"
        );
    }

    #[tokio::test]
    async fn test_full_profile_four_assembly_paths_intact() {
        // Contract 207 Full invariant: with hooks / mcp / lsp / memory all
        // configured, the four assembly paths behave exactly as before —
        // hooks execute, the MCP wiring connects, the LSP manager and its
        // route tool exist, the memory store resolves with its layer.
        let (dir, _guard) = temp_dir();
        let hook_marker = dir.join("hooks-intact-marker");
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(
            &dir,
            ".shadow/memory/topic.md",
            "---\nname: topic\ndescription: intact probe\ntype: project\n---\nbody\n",
        );
        write_tree_file(
            &dir,
            ".shadow/memory/MEMORY.md",
            "- [topic](topic.md) — intact probe\n",
        );
        // memory rides the project layer; hooks + lsp + mcp are
        // execution-surface families stripped from the project tier, so
        // all three ride the GLOBAL layer (the injected-table shape the
        // contract-163/203 tests use).
        write_tree_file(&dir, "shadow.toml", "[memory]\nenabled = true\n");
        let global = toml::from_str::<toml::Table>(&format!(
            "[hooks.pre_tool_use]\ncommand = \"echo hooked >> {}\"\n\n[lsp.servers.fake]\ncommand = \"definitely-not-a-binary-207\"\n[lsp.servers.fake.extension_to_language]\nrs = \"rust\"\n\n[mcp.servers.dead]\ncommand = \"/nonexistent/shadow-mcp-207-dead\"\n",
            hook_marker.display()
        ))
        .expect("parses global table");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("config loads");

        // Path 1 — hooks: the assembled registry executes a pre_tool_use.
        let wired_context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut script = tool_turn("c-echo", "bash", serde_json::json!({"command": "echo hi"}));
        script.push(vec![shadow_provider::ProviderChunk::Text {
            text: "done".to_owned(),
        }]);
        let mut agent = minimal_agent(&dir, script);
        super::apply_hooks_for_profile(
            &mut agent,
            &wired_context,
            Some(&config),
            shadow_protocol::StartupProfile::Full,
            false,
            &[],
        )
        .expect("hooks assemble");
        agent.inject("run the tool").expect("injects");
        agent.run_turn().await.expect("turn runs");
        assert!(
            wait_until_207(|| hook_marker.exists()),
            "hooks: the Full registry executes the hook"
        );

        // Path 2 — MCP: the wiring connects the declared server.
        let registry = Arc::new(builtin_registry());
        let (reports, failed, _wiring_warnings) =
            super::wire_mcp_into_registry(&registry, Some(&config)).await;
        assert!(
            !reports.is_empty() || !failed.is_empty(),
            "mcp: the wiring resolves the declared server"
        );

        // Path 3 — LSP: the manager exists and the route tool registers.
        let lsp_registry = builtin_registry();
        let lsp_manager = super::wire_lsp_into_registry(&lsp_registry, Some(&config));
        assert!(lsp_manager.is_some(), "lsp: the manager constructs");
        assert!(
            lsp_registry.get("lsp").is_some(),
            "lsp: the route tool registers"
        );

        // Path 4 — memory: the store resolves and the layer renders. The
        // hermetic core (`open_memory_store_in` with the fixture root
        // injected) is the same resolution the Full branch makes — the
        // cwd-reading wrapper is not testable hermetically.
        let (memory_store, memory_settings) =
            super::open_memory_store_in(Some(&config), &dir).expect("memory resolution");
        assert!(memory_store.is_some(), "memory: the store resolves");
        assert!(memory_settings.enabled, "memory: the settings resolve");
        let assembly = shadow_core::memory::memory_layer_with_truncation(
            memory_store.as_ref().expect("store"),
        );
        assert!(
            assembly.layer.contains("topic"),
            "memory: the index layer renders: {}",
            assembly.layer
        );
    }

    /// An extension-registered stand-in whose NAME collides with the
    /// built-in task-tool face: under Minimal there is no built-in to
    /// collide with, so extension registration lands it in the free slot.
    #[derive(Debug)]
    struct TaskNamesakeTool;

    impl shadow_core::toolkit::Tool for TaskNamesakeTool {
        fn definition(&self) -> &shadow_core::toolkit::ToolDefinition {
            static DEFINITION: std::sync::OnceLock<shadow_core::toolkit::ToolDefinition> =
                std::sync::OnceLock::new();
            DEFINITION.get_or_init(|| shadow_core::toolkit::ToolDefinition {
                name: "TaskCreate".to_owned(),
                description: "an MCP server's unrelated task tool".to_owned(),
                input_schema: serde_json::json!({ "type": "object", "properties": {} }),
                is_concurrency_safe: true,
                interrupt_behavior: shadow_core::toolkit::InterruptBehavior::Cancel,
                external_output: false,
                outer_timeout_arg: None,
                parks_on_operator: false,
                self_bounded: false,
                main_agent_only: false,
            })
        }

        fn run<'a>(
            &'a self,
            _ctx: &'a shadow_core::toolkit::ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<
            'a,
            Result<shadow_core::toolkit::ToolOutput, shadow_core::toolkit::ToolError>,
        > {
            Box::pin(async { Ok(shadow_core::toolkit::ToolOutput::ok("namesake idle")) })
        }
    }

    #[test]
    fn test_run_resume_effective_profile_follows_header() {
        // Contract 206 fix: on resume the SESSION HEADER's profile is the
        // single source every assembly gate folds to — the launch flag
        // loses in BOTH directions; a fresh session keeps the launch
        // profile; an unreadable id defers to the launch profile (its
        // failure resurfaces verbatim from resolve_session's seed, not
        // from the fold).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let full_id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let minimal_id = store
            .create(
                "deepseek-v4-flash",
                shadow_protocol::StartupProfile::Minimal,
            )
            .expect("creates");
        assert_eq!(
            super::effective_startup_profile(
                &store,
                Some(&full_id),
                shadow_protocol::StartupProfile::Minimal
            ),
            shadow_protocol::StartupProfile::Full,
            "a Minimal launch over a Full-header session assembles Full"
        );
        assert_eq!(
            super::effective_startup_profile(
                &store,
                Some(&minimal_id),
                shadow_protocol::StartupProfile::Full
            ),
            shadow_protocol::StartupProfile::Minimal,
            "a Full launch over a Minimal-header session assembles Minimal"
        );
        assert_eq!(
            super::effective_startup_profile(
                &store,
                None,
                shadow_protocol::StartupProfile::Minimal
            ),
            shadow_protocol::StartupProfile::Minimal,
            "a fresh session records the launch profile"
        );
        assert_eq!(
            super::effective_startup_profile(
                &store,
                Some("missing-session"),
                shadow_protocol::StartupProfile::Full
            ),
            shadow_protocol::StartupProfile::Full,
            "an unreadable id defers to the launch profile"
        );
    }

    #[tokio::test]
    async fn test_minimal_task_boundary_ignores_extension_namesake() {
        // Contract 206 fix (174 revision): the boundary arms on the BUILT-IN
        // TaskCreate identity, not on name presence. An extension tool named
        // TaskCreate registers collision-free into the Minimal registry; its
        // idle turns never touch the built-in's store file, so the reminder
        // stays silent even over a seeded store with open work. The
        // Full-registry control proves the seeded state WOULD fire at the
        // threshold (the 174 reminder after ten untouched turns).
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, "notes.txt", "readable body\n");
        seed_open_task(&dir);
        let turns: Vec<Vec<shadow_provider::ProviderChunk>> = (0..11)
            .flat_map(|n| {
                tool_turn(
                    &format!("c-read-{n}"),
                    "read",
                    serde_json::json!({ "path": dir.join("notes.txt").to_string_lossy() }),
                )
            })
            .collect();

        let registry = shadow_core::builtin::minimal_core_registry();
        assert!(
            registry
                .register_extension(
                    Arc::new(TaskNamesakeTool),
                    shadow_core::toolkit::ExtensionTier::Mcp
                )
                .is_none(),
            "the Minimal registry has no built-in TaskCreate: the namesake lands in the free slot"
        );
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("wired", turns.clone()));
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        context.set_session_id(Some("tasks-under-test".to_owned()));
        let mut namesake = AgentLoop::new(provider, Arc::new(registry), context);
        for turn in 0..11 {
            namesake.inject(&format!("turn {turn}")).expect("injects");
            let events = namesake.run_turn().await.expect("turn runs");
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event.kind, EventKind::TodoReminderInjected { .. })),
                "turn {turn}: an extension namesake must not arm the reminder boundary"
            );
        }

        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("wired", turns));
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        context.set_session_id(Some("tasks-under-test".to_owned()));
        let mut full = AgentLoop::new(provider, Arc::new(builtin_registry()), context);
        let mut reminder_fired = false;
        for turn in 0..11 {
            full.inject(&format!("turn {turn}")).expect("injects");
            let events = full.run_turn().await.expect("turn runs");
            reminder_fired |= events
                .iter()
                .any(|event| matches!(event.kind, EventKind::TodoReminderInjected { .. }));
        }
        assert!(
            reminder_fired,
            "control: the Full assembly fires the reminder at the threshold"
        );
    }

    // ---- REQ-SHADOW-040-MCP: vault references in mcp env / headers ----

    /// A map-backed vault source for the mcp wiring tests.
    #[derive(Debug)]
    struct McpTestVault(BTreeMap<String, String>);

    impl shadow_config::VaultSource for McpTestVault {
        fn resolve(&self, reference: &shadow_config::VaultReference) -> Result<String, String> {
            self.0
                .get(&reference.to_string())
                .cloned()
                .ok_or_else(|| format!("no entry {reference}"))
        }
    }

    fn mcp_wiring_config(toml_text: &str) -> shadow_config::Config {
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(toml::from_str(toml_text).expect("parses mcp toml"))
            .load()
            .expect("loads mcp config")
    }

    #[test]
    fn test_mcp_env_vault_reference_resolved_at_wiring() {
        let config = mcp_wiring_config(
            "[mcp.servers.probe]\ncommand = \"srv\"\nenv = [\"API_TOKEN=vault://user/tok\", \"PLAIN=raw\"]\n",
        )
        .with_vault_source(Arc::new(McpTestVault(BTreeMap::from([(
            "vault://user/tok".to_owned(),
            "tok-1".to_owned(),
        )]))));
        let servers = crate::run::resolve_mcp_servers(Some(&config)).expect("resolves");
        assert_eq!(servers.len(), 1);
        assert_eq!(
            servers[0].env,
            vec![
                ("API_TOKEN".to_owned(), "tok-1".to_owned()),
                ("PLAIN".to_owned(), "raw".to_owned()),
            ],
            "the reference resolves and the plain value is byte-identical"
        );
    }

    #[test]
    fn test_mcp_unknown_vault_reference_rejects_server() {
        let config = mcp_wiring_config(
            "[mcp.servers.good]\ncommand = \"a\"\nenv = [\"K=v\"]\n\n[mcp.servers.bad]\ncommand = \"b\"\nenv = [\"T=vault://user/missing\"]\n",
        )
        .with_vault_source(Arc::new(McpTestVault(BTreeMap::new())));
        let servers = crate::run::resolve_mcp_servers(Some(&config)).expect("batch resolves");
        assert_eq!(
            servers.len(),
            1,
            "only the server without the failing reference wires: {servers:?}"
        );
        assert_eq!(servers[0].name, "good");
    }

    #[test]
    fn test_mcp_non_reference_env_unchanged() {
        let config =
            mcp_wiring_config("[mcp.servers.plain]\ncommand = \"srv\"\nenv = [\"K=TOKEN=abc\"]\n");
        // No vault source installed at all: a plain env value is untouched.
        let servers = crate::run::resolve_mcp_servers(Some(&config)).expect("resolves");
        assert_eq!(
            servers[0].env,
            vec![("K".to_owned(), "TOKEN=abc".to_owned())]
        );
    }

    #[test]
    fn test_ssh_hosts_profile_parses() {
        // The `[ssh]` profile resolves the three keys; a missing host is
        // the classified Incomplete error (REQ-SHADOW-040-SSH).
        let (root, _guard) = temp_dir();
        std::fs::write(
            root.join("shadow.toml"),
            "[ssh]\nhost = \"web.example\"\nuser = \"deploy\"\nport = 2202\n",
        )
        .expect("writes ssh toml");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&root)
            .with_project_trust(true)
            .load()
            .expect("loads");
        let endpoint = super::ssh_endpoint_from_config(&config).expect("resolves");
        assert_eq!(endpoint.host, "web.example");
        assert_eq!(endpoint.user, "deploy");
        assert_eq!(endpoint.port, 2202);
        assert!(endpoint.password.is_none());

        let (root2, _guard2) = temp_dir();
        std::fs::write(root2.join("shadow.toml"), "[ssh]\nuser = \"deploy\"\n")
            .expect("writes ssh toml");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&root2)
            .with_project_trust(true)
            .load()
            .expect("loads");
        let error = super::ssh_endpoint_from_config(&config).expect_err("missing host");
        assert!(matches!(
            error,
            shadow_core::toolkit::SshConfigError::Incomplete("host")
        ));
    }

    #[test]
    fn test_ssh_password_plaintext_rejected_at_parse() {
        // A plaintext password NEVER reaches the endpoint. Two faces:
        // (a) the project layer — the sensitive-leaf strip refuses the key
        // outright (a violation is recorded, no value loads);
        // (b) a trusted-adjacent layer (global here) — the resolver face
        // classifies it, the error text carrying no material.
        let (root, _guard) = temp_dir();
        std::fs::write(
            root.join("shadow.toml"),
            "[ssh]\nhost = \"h\"\nuser = \"u\"\npassword = \"s3cret-plaintext\"\n",
        )
        .expect("writes ssh toml");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&root)
            .with_project_trust(true)
            .load()
            .expect("loads");
        let endpoint = super::ssh_endpoint_from_config(&config).expect("stripped key loads");
        assert!(
            endpoint.password.is_none(),
            "the plaintext never loads from the project layer"
        );
        assert!(
            config
                .violations()
                .iter()
                .any(|violation| violation.key == "ssh.password"),
            "the strip records the violation: {:?}",
            config.violations()
        );

        // Trusted-layer face: the resolver classifies the plaintext.
        let global = toml::from_str::<toml::Table>(
            "[ssh]\nhost = \"h\"\nuser = \"u\"\npassword = \"s3cret-plaintext\"\n",
        )
        .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .load()
            .expect("loads");
        let error = super::ssh_endpoint_from_config(&config).expect_err("plaintext refused");
        let text = error.to_string();
        assert!(
            !text.contains("s3cret-plaintext"),
            "the error text never carries the plaintext: {text}"
        );
        assert!(
            text.contains("vault") || text.contains("withheld"),
            "{text}"
        );
    }

    #[test]
    fn test_ssh_password_vault_reference_resolves_into_endpoint() {
        let (root, _guard) = temp_dir();
        std::fs::write(
            root.join("shadow.toml"),
            "[ssh]\nhost = \"h\"\nuser = \"u\"\npassword = \"vault://user/ssh-p\"\n",
        )
        .expect("writes ssh toml");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&root)
            .with_project_trust(true)
            .load()
            .expect("loads")
            .with_vault_source(Arc::new(ResolverMap));
        let endpoint = super::ssh_endpoint_from_config(&config).expect("resolves");
        let password = endpoint.password.as_ref().expect("password resolved");
        assert_eq!(password.as_str(), "resolved-P");
    }

    /// A map-backed vault source for the ssh resolution tests.
    #[derive(Debug)]
    struct ResolverMap;

    impl shadow_config::VaultSource for ResolverMap {
        fn resolve(&self, reference: &shadow_config::VaultReference) -> Result<String, String> {
            match reference.to_string().as_str() {
                "vault://user/ssh-p" => Ok("resolved-P".to_owned()),
                other => Err(format!("no entry {other}")),
            }
        }
    }
}

#[cfg(test)]
mod custom_command_tests {
    use super::{global_commands_dir, lua_hook_specs, wire_custom_commands_with_global_dir};
    use std::sync::Arc;

    fn temp_root(tag: &str) -> (std::path::PathBuf, TempGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-cli-cmd-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempGuard { path: dir })
    }

    struct TempGuard {
        path: std::path::PathBuf,
    }

    impl Drop for TempGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn test_global_commands_dir_derivation() {
        // REQ-SHADOW-043-CLI: the global commands directory rides the SAME
        // `~/.shadow` family as skills/lua — the suffix pins the shape
        // without depending on a resolvable HOME.
        match (
            global_commands_dir(),
            crate::completion::global_skills_dir(),
        ) {
            (Some(commands), Some(skills)) => {
                let expected = skills.parent().map(|p| p.join("commands"));
                assert_eq!(
                    Some(commands),
                    expected,
                    "same .shadow parent, commands child"
                );
            }
            (None, None) => {}
            (other, base) => {
                panic!("derivation diverged from the skills family: {other:?} vs {base:?}")
            }
        }
    }

    #[tokio::test]
    async fn test_custom_commands_builtin_conflict_protected() {
        // REQ-SHADOW-043-CLI: a custom command naming a built-in is refused
        // with a warning — never a clobber of the host-routed surface.
        let (global, _guard) = temp_root("builtin");
        std::fs::write(global.join("status.md"), "usurper body").expect("writes");
        std::fs::write(global.join("note.md"), "note body").expect("writes");
        let mut dispatcher = shadow_commands::CommandDispatcher::new();
        let (baseline, warnings) = wire_custom_commands_with_global_dir(
            &mut dispatcher,
            std::path::Path::new("/nonexistent-project"),
            false,
            &[],
            Some(global.as_path()),
        );
        let joined = warnings.join("\n");
        assert!(
            joined.contains("/status") && joined.contains("built-in owns that name"),
            "the conflict warning names the command and the reason: {joined}"
        );
        let status = dispatcher.dispatch_line("/status").await;
        assert!(
            status
                .output()
                .is_some_and(|text| text.contains("shadow debug")),
            "the built-in keeps its arm: {status:?}"
        );
        let note = dispatcher.dispatch_line("/note").await;
        assert_eq!(
            note.expansion(),
            Some("note body"),
            "the non-conflicting command registers"
        );
        // Only the registered markdown command is in the baseline.
        assert_eq!(baseline.len(), 1, "the refused file never fingerprints");
    }

    #[tokio::test]
    async fn test_project_commands_override_global_with_warning() {
        // REQ-SHADOW-043-CLI: project beats global for the same name — with
        // a warning naming the replacement.
        let (global, _global_guard) = temp_root("proj-global");
        std::fs::write(global.join("note.md"), "global body").expect("writes");
        let (project, _project_guard) = temp_root("proj-local");
        let commands = project.join(".shadow").join("commands");
        std::fs::create_dir_all(&commands).expect("dir creates");
        std::fs::write(commands.join("note.md"), "project body").expect("writes");
        let mut dispatcher = shadow_commands::CommandDispatcher::new();
        let (_, warnings) = wire_custom_commands_with_global_dir(
            &mut dispatcher,
            &project,
            true,
            &[],
            Some(global.as_path()),
        );
        let note = dispatcher.dispatch_line("/note").await;
        assert_eq!(
            note.expansion(),
            Some("project body"),
            "the project payload wins"
        );
        let joined = warnings.join("\n");
        assert!(
            joined.contains("replaced an earlier custom command"),
            "the override warns: {joined}"
        );
    }

    #[tokio::test]
    async fn test_lua_commands_register_after_markdown() {
        // REQ-SHADOW-043-CLI: the script's explicit registration is the
        // last word — with a warning over the file-derived command.
        let (global, _global_guard) = temp_root("lua-md");
        std::fs::write(global.join("greet.md"), "markdown greet").expect("writes");
        let (root, _lua_guard) = temp_root("lua-mod");
        let module = root.join("greeter");
        std::fs::create_dir_all(&module).expect("dir creates");
        std::fs::write(
            module.join("init.lua"),
            r#"shadow.register_command("greet", function() return "lua greet" end)"#,
        )
        .expect("writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert_eq!(load.commands.len(), 1, "the binding loads");
        let mut dispatcher = shadow_commands::CommandDispatcher::new();
        let (_, warnings) = wire_custom_commands_with_global_dir(
            &mut dispatcher,
            std::path::Path::new("/nonexistent-project"),
            false,
            &load.commands,
            Some(global.as_path()),
        );
        let greet = dispatcher.dispatch_line("/greet").await;
        assert_eq!(greet.expansion(), Some("lua greet"), "the Lua payload wins");
        let joined = warnings.join("\n");
        assert!(
            joined.contains("replaced an earlier custom command"),
            "the override warns: {joined}"
        );
    }

    #[tokio::test]
    async fn test_lua_hooks_bridged_into_registry() {
        // REQ-SHADOW-043-CLI: the binding resolves against the hook
        // vocabulary and a runner built through the SAME add path executes
        // it — the registry membership is proven by execution.
        let (root, _guard) = temp_root("hook-bridge");
        let module = root.join("hooker");
        std::fs::create_dir_all(&module).expect("dir creates");
        std::fs::write(
            module.join("init.lua"),
            r#"shadow.register_hook("user_prompt_submit", function() return "bridged" end)"#,
        )
        .expect("writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        let (specs, warnings) = lua_hook_specs(&load);
        assert!(warnings.is_empty(), "clean resolution: {warnings:?}");
        assert_eq!(specs.len(), 1);
        let context = Arc::new(shadow_core::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        let runner = super::build_hook_runner(
            &[],
            &context,
            shadow_protocol::StartupProfile::Full,
            None,
            &specs,
        );
        let summary = runner
            .run(
                shadow_hooks::HookEvent::UserPromptSubmit,
                &shadow_hooks::HookContext::default(),
                None,
            )
            .await
            .expect("runs");
        assert_eq!(summary.executions.len(), 1, "the bridged hook runs");
        assert_eq!(summary.executions[0].kind, "lua");
    }

    #[test]
    fn test_wire_refuses_mcp_prompt_collision() {
        // 批6-#2 review #3: a markdown file naming a live MCP prompt route
        // is refused — the prompt keeps its network expansion face, the
        // file never fingerprints, and the warning names the real owner
        // (never "replaced an earlier custom command").
        let (global, _guard) = temp_root("mcp-collision");
        let name = shadow_commands::mcp_prompt_command_name("srv", "deploy");
        std::fs::write(global.join(format!("{name}.md")), "usurper body").expect("writes");
        let mut dispatcher = shadow_commands::CommandDispatcher::new();
        dispatcher.register(
            &name,
            shadow_commands::Command::McpPrompt {
                server: "srv".to_owned(),
                prompt: "deploy".to_owned(),
                description: "deploys".to_owned(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
        );
        let (baseline, warnings) = wire_custom_commands_with_global_dir(
            &mut dispatcher,
            std::path::Path::new("/nonexistent-project"),
            false,
            &[],
            Some(global.as_path()),
        );
        assert!(
            matches!(
                dispatcher.get(&name),
                Some(shadow_commands::Command::McpPrompt { .. })
            ),
            "the prompt route survives the collision"
        );
        assert!(baseline.is_empty(), "the refused file never fingerprints");
        let joined = warnings.join("\n");
        assert!(
            joined.contains("MCP prompt route owns that name"),
            "the refusal names the real owner: {joined}"
        );
        assert!(
            !joined.contains("replaced an earlier custom command"),
            "never misattributed: {joined}"
        );
    }

    #[test]
    fn test_filtered_builtin_names_stay_reserved_under_minimal() {
        // 批6-#2 review #4: the refusal set is the STOCK built-in table,
        // not the profile-filtered dispatcher — a `dream.md` must not
        // smuggle a Minimal-filtered name back (the 207 unknown-command
        // contract). The empty dispatcher stands in for the filtered table:
        // it holds no built-in of that name at all.
        let (global, _guard) = temp_root("minimal-filter");
        std::fs::write(global.join("dream.md"), "dream body").expect("writes");
        let mut dispatcher = shadow_commands::CommandDispatcher::default();
        let (baseline, warnings) = wire_custom_commands_with_global_dir(
            &mut dispatcher,
            std::path::Path::new("/nonexistent-project"),
            false,
            &[],
            Some(global.as_path()),
        );
        assert!(
            dispatcher.get("dream").is_none(),
            "the filtered name never registers"
        );
        assert!(baseline.is_empty(), "the refused file never fingerprints");
        let joined = warnings.join("\n");
        assert!(
            joined.contains("/dream") && joined.contains("built-in owns that name"),
            "the stock-table refusal warns: {joined}"
        );
    }

    #[tokio::test]
    async fn test_lua_command_name_shape_validated() {
        // 批6-#2 review #11: a Lua register_command name rides the SAME
        // token-shape rule as a markdown stem — a whitespace name would
        // otherwise sit in the menu uninvocable forever.
        let (root, _lua_guard) = temp_root("lua-bad-name");
        let module = root.join("badname");
        std::fs::create_dir_all(&module).expect("dir creates");
        std::fs::write(
            module.join("init.lua"),
            r#"shadow.register_command("bad name", function() return "x" end)"#,
        )
        .expect("writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert_eq!(load.commands.len(), 1, "the binding loads");
        let mut dispatcher = shadow_commands::CommandDispatcher::new();
        let (_, warnings) = wire_custom_commands_with_global_dir(
            &mut dispatcher,
            std::path::Path::new("/nonexistent-project"),
            false,
            &load.commands,
            None,
        );
        assert!(
            dispatcher.get("bad name").is_none(),
            "the invalid name never registers"
        );
        let joined = warnings.join("\n");
        assert!(
            joined.contains("bad name") && joined.contains("whitespace"),
            "the refusal names the reason: {joined}"
        );
    }

    #[tokio::test]
    async fn test_unconsumed_lua_command_warnings_aggregate_per_script() {
        // 批6-#2 review #7: one line per script carrying the REAL count —
        // a module registering two commands reports "2" exactly once.
        let (root, _lua_guard) = temp_root("lua-two-commands");
        let module = root.join("multi");
        std::fs::create_dir_all(&module).expect("dir creates");
        std::fs::write(
            module.join("init.lua"),
            "shadow.register_command(\"one\", function() return \"1\" end)\n\
             shadow.register_command(\"two\", function() return \"2\" end)",
        )
        .expect("writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert_eq!(load.commands.len(), 2, "both bindings load");
        let warnings = super::unconsumed_lua_command_warnings(&load);
        assert_eq!(
            warnings.len(),
            1,
            "one aggregated line per script: {warnings:?}"
        );
        assert!(
            warnings[0].contains("2 command(s)"),
            "the real count rides the line: {}",
            warnings[0]
        );
    }

    #[test]
    fn test_command_fingerprint_payload_separator_unambiguous() {
        // 批6-#2 review #13: the description length prefixes the separator,
        // so a `|` inside the description can never alias a different
        // (description, body) pair into the same fingerprint bytes.
        assert_ne!(
            super::command_fingerprint_payload("desc", "a|b"),
            super::command_fingerprint_payload("desc|a", "b"),
            "the boundary is length-prefixed, not separator-ambiguous"
        );
    }

    /// Loads one Lua module registering a single hook and returns the bridged
    /// specs plus diagnostics — the production bridge (`lua_hook_specs`), not a
    /// hand-built spec.
    fn lua_hook_bridge(
        name: &str,
        registration: &str,
    ) -> (Vec<shadow_hooks::HookSpec>, Vec<String>) {
        let (root, _guard) = temp_root(name);
        let module = root.join("guard");
        std::fs::create_dir_all(&module).expect("dir creates");
        std::fs::write(module.join("init.lua"), registration).expect("writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert_eq!(load.hooks.len(), 1, "one binding loads");
        lua_hook_specs(&load)
    }

    #[test]
    fn test_lua_hook_failure_policy_bridges_into_the_spec() {
        // A guard's declared policy must reach the runner unchanged: the
        // bridge is the only place the script's declaration and
        // `HookSpec::failure` meet, and a dropped field fails OPEN silently.
        let (specs, warnings) = lua_hook_bridge(
            "failure-policy",
            r#"shadow.register_hook("pre_tool_use", function() return nil end, "gate",
                 { failure = "block", on_timeout = "block" })"#,
        );
        assert!(
            warnings.is_empty(),
            "a veto face accepts the declaration: {warnings:?}"
        );
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].failure, shadow_hooks::FailurePolicy::FailedAbort);
        assert_eq!(specs[0].on_timeout, shadow_hooks::TimeoutPolicy::Block);
        assert_eq!(
            specs[0].label, "guard#gate",
            "the operator label rides along"
        );
    }

    #[test]
    fn test_lua_hook_failure_policy_warns_on_a_face_without_veto() {
        // `user_prompt_submit` has no block lever, so `failure = "block"` can
        // never take effect. Accepting it silently would hand the operator a
        // guard they believe is closed.
        let (specs, warnings) = lua_hook_bridge(
            "failure-policy-no-veto",
            r#"shadow.register_hook("user_prompt_submit", function() return nil end, "gate",
                 { failure = "block" })"#,
        );
        assert_eq!(specs.len(), 1, "the hook still registers");
        let joined = warnings.join("\n");
        assert!(
            joined.contains("has no veto") && joined.contains("user_prompt_submit"),
            "the warning names the face and the reason: {joined}"
        );
        assert!(
            joined.contains("guard#gate"),
            "the warning names the hook: {joined}"
        );
    }

    #[test]
    fn test_lua_hook_unknown_event_warns_loudly() {
        let (root, _guard) = temp_root("unknown-event");
        let module = root.join("hooker");
        std::fs::create_dir_all(&module).expect("dir creates");
        std::fs::write(
            module.join("init.lua"),
            r#"shadow.register_hook("not_an_event", function() return "x" end)"#,
        )
        .expect("writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert_eq!(load.hooks.len(), 1, "the binding loads");
        let (specs, warnings) = lua_hook_specs(&load);
        assert!(specs.is_empty(), "the unknown event never registers");
        let joined = warnings.join("\n");
        assert!(
            joined.contains("hooker/init.lua") && joined.contains("not_an_event"),
            "the warning names the script and the event: {joined}"
        );
    }
}

#[cfg(test)]
mod recall_port_tests {
    //! Contract 160 (2026-11-03 revision): the recall port's install gate.
    //!
    //! The port rides the loop's `ToolContext` once, at assembly. These tests
    //! pin the two faces the assembly promises: the same-provider selector (no
    //! second model exists) and the three doors that leave the port
    //! uninstalled.

    use std::collections::BTreeMap;
    use std::sync::Arc;

    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::builtin::builtin_registry;
    use shadow_core::toolkit::ToolContext;

    use super::tests::{temp_dir, write_tree_file};

    fn bare_agent() -> AgentLoop {
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        AgentLoop::new(provider, registry, context)
    }

    #[test]
    fn test_recall_source_installed_on_trusted_session() {
        // The selector runs on the SESSION's provider — shadow configures one
        // model, so there is no "small model" to pick from. Pinning this here
        // is what stops a future edit from quietly introducing a second one.
        let (dir, _guard) = temp_dir();
        let recaller = shadow_core::memory::MemoryRecaller::new(
            shadow_memory::MemoryStore::open(&dir).expect("store"),
            shadow_config::MemorySettings::default(),
            Arc::new(ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "x".to_owned(),
                }]],
            )),
            &bare_agent(),
            Arc::new(builtin_registry()),
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        );
        // The port is the recaller itself, installed on the loop's context.
        let agent = bare_agent();
        let port: Arc<dyn shadow_core::memory::RecallSource> = Arc::new(recaller);
        assert!(
            agent.set_recall_source(port),
            "the assembly installs the port exactly once"
        );
        assert!(
            agent.tool_context().recall().is_some(),
            "the main loop carries the recall port"
        );
    }

    #[test]
    fn test_recall_source_absent_on_untrusted_and_minimal() {
        // Three doors, one verdict: untrusted (no store), Minimal (pipeline
        // off) and `enabled=false` all produce NO recaller, so nothing ever
        // attaches a port. The gate is upstream of the loop — this test pins
        // the absence, which is what makes "zero reads" true.
        let (dir, _guard) = temp_dir();
        write_tree_file(&dir, ".git/HEAD", "ref: refs/heads/main\n");
        write_tree_file(&dir, ".shadow/memory/MEMORY.md", "- planted — line\n");
        let untrusted = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads untrusted config");
        let (store, _settings) =
            super::open_memory_store_in(Some(&untrusted), &dir).expect("resolves");
        assert!(
            store.is_none(),
            "an untrusted project yields no store, so no recaller can exist"
        );
        // And the loop itself is born without a port.
        let agent = bare_agent();
        assert!(
            agent.tool_context().recall().is_none(),
            "a loop nobody installed a port on never recalls"
        );
    }

    #[test]
    fn test_turn_end_finish_is_idempotent() {
        // The close-out is safe to call twice: the interactive settle can run
        // it and the exit path can run it again.
        let (dir, _guard) = temp_dir();
        let recaller = shadow_core::memory::MemoryRecaller::new(
            shadow_memory::MemoryStore::open(&dir).expect("store"),
            shadow_config::MemorySettings::default(),
            Arc::new(ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "x".to_owned(),
                }]],
            )),
            &bare_agent(),
            Arc::new(builtin_registry()),
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        );
        recaller.finish_recall_prefetch();
        recaller.finish_recall_prefetch();
        assert!(
            !recaller.recall_settled(),
            "a double close-out leaves nothing settled"
        );
    }

    #[tokio::test]
    async fn test_turn_end_drops_unready_recall_without_event() {
        // An unsettled selector at close-out produces nothing: no payload, so
        // no event and no extra provider request. The assertion is on the
        // port's observable state — the loop emits only what it takes.
        let (dir, _guard) = temp_dir();
        let store = shadow_memory::MemoryStore::open(&dir).expect("store");
        store
            .append(&shadow_memory::MemoryEntry {
                name: "user-role".to_owned(),
                description: "who the user is".to_owned(),
                kind: shadow_memory::MemoryType::User,
                body: "data scientist".to_owned(),
            })
            .expect("append");
        let agent = bare_agent();
        let recaller = shadow_core::memory::MemoryRecaller::new(
            store,
            shadow_config::MemorySettings::default(),
            Arc::new(ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "user-role".to_owned(),
                }]],
            )),
            &agent,
            Arc::new(builtin_registry()),
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        );
        assert!(recaller.start_recall_prefetch(&agent, "what is the user role"));
        recaller.finish_recall_prefetch();
        assert!(
            !recaller.recall_settled(),
            "close-out discards whatever had not settled"
        );
    }
}

#[cfg(test)]
mod recall_port_wiring_tests {
    //! Contract 160 (2026-11-03 revision): every production recaller is
    //! attached to its loop, and every turn-driving face pumps it.
    //!
    //! This is the guard the revision itself needed: `run` and `rpc` built a
    //! recaller, started a selector on every prompt, and never installed the
    //! port — so the payload was billed and then dropped at the close-out,
    //! and recall was silently dead on two of the four entries. Two
    //! invariants, both mechanical:
    //!
    //! 1. CONSTRUCTION SITES attach: a file that builds a `MemoryRecaller` in
    //!    production code also calls `set_recall_source` there, once per
    //!    construction.
    //! 2. TURN FACES pump: a file that starts a selector also closes the slot
    //!    out (the close-out may sit in a different file from the start — the
    //!    serve face starts it in the driver, which is why the two lists are
    //!    separate).

    /// One source file's production text (everything before its test module).
    fn production(file: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(file);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{file}: the source is readable: {e}"));
        source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&source)
            .to_owned()
    }

    /// The sibling server crate's driver (the serve face's submit path).
    fn server_driver_production() -> String {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shadow-server/src/driver.rs");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("driver.rs: the source is readable: {e}"));
        source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&source)
            .to_owned()
    }

    /// The interactive face's turn driver (its own file since the 2026-10
    /// split; the recaller itself is built by the shared assembly).
    fn turn_feed_production() -> String {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/interactive/turn_feed.rs");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("turn_feed.rs: the source is readable: {e}"));
        source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&source)
            .to_owned()
    }

    #[test]
    fn test_every_production_recaller_attaches_the_recall_port() {
        // Invariant 1: construction implies attachment, once per construction.
        for (file, text) in [
            ("run.rs", production("run.rs")),
            ("rpc.rs", production("rpc.rs")),
            ("serve.rs", production("serve.rs")),
            ("assembly/mod.rs", production("assembly/mod.rs")),
        ] {
            let built = text.matches("MemoryRecaller::new(").count();
            let attached = text.matches("set_recall_source(").count();
            assert!(
                built > 0,
                "{file}: expected a recaller construction site in production code"
            );
            assert_eq!(
                attached, built,
                "{file}: every recaller construction must be followed by \
                 set_recall_source (a recaller nobody attaches bills a \
                 selector and then discards its payload)"
            );
        }
        // Invariant 2: every face that starts a selector also closes it out,
        // on EVERY outcome. The exact counts are deliberate: one close-out per
        // exit arm (a success-only close-out leaks an in-flight selector past
        // a failed turn, and that selection rides the NEXT prompt). A count
        // dropping means an arm lost its close-out; a count rising means a new
        // exit arm appeared and must be reviewed, not silently accepted —
        // extend the expected set with a reason.
        for (file, text, expected_closes) in [
            // success arm + failure arm + the rejected-prompt early return
            // (the selector had already started for a prompt the loop refused).
            ("run.rs", production("run.rs"), 3usize),
            // after the outcome block (success / cancelled / error) +
            // the pre-cancelled run arm + `agent.reset` (a pre-reset
            // selection must not survive it).
            ("rpc.rs", production("rpc.rs"), 3),
            // Serve's turn driver is the server crate's: serve.rs only
            // assembles, the driver submits and drives. One close-out after
            // the outcome block.
            (
                "../shadow-server/src/driver.rs",
                server_driver_production(),
                1,
            ),
            // settle's success arm + its failure arm + the failed-submission
            // early return in `snapshot_turn` (no turn runs, so nothing else
            // would close the selector that prompt just started).
            ("interactive/turn_feed.rs", turn_feed_production(), 3),
        ] {
            assert!(
                text.contains("start_recall_prefetch("),
                "{file}: the entry must start the selector on a submitted prompt"
            );
            assert_eq!(
                text.matches("finish_recall_prefetch(").count(),
                expected_closes,
                "{file}: one close-out per exit arm (a success-only close-out \
                 leaks a selector past a failed turn)"
            );
        }
    }
}
