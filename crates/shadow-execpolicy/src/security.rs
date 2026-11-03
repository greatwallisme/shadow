//! Security-key whitelist (HLD §3.3).
//!
//! Security-sensitive keys (provider API keys, telemetry/audit switches,
//! sandbox force, auto-mode classifier) may only be set by global / env /
//! trusted-local layers — never by a project layer.
//!
//! Layer admission nuance (review SC-4, batch 4b): the env layer of
//! shadow-config only injects the six sections in its `ENV_SCOPE`
//! (`permissions` / `provider` / `sandbox` / `telemetry` / `effort` /
//! `model`). For the classified families living OUTSIDE those sections —
//! `tools.*`, `hooks.*`, `features.*`, `lsp.*`, `workspace.*`, `audit.*`,
//! `web.*` — a `SHADOW_*` attempt is a SILENT NO-OP, so the env admission
//! in the per-family notes below is vacuous there: those keys are settable
//! at the trusted FILE layers (managed/global/trusted-local) in practice.
//! The strip enforcement itself is unaffected — the claim that project /
//! untrusted-local layers can never set these keys holds for every family.

use std::str::FromStr as _;

/// A security-sensitive configuration key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurityKey {
    ProviderApiKey,
    Telemetry,
    Audit,
    SandboxForce,
    AutoMode,
    /// The runtime auto-approve switch `permissions.mode` — the only live
    /// `allow` gate — must never be set by a project layer (contract 042).
    PermissionMode,
    /// The bash shell command prefix `tools.bash.command_prefix`
    /// (contract 129): operator-trusted shell code prepended to every
    /// `bash` command. A project-layer `shadow.toml` could otherwise
    /// inject arbitrary shell into the bash tool (contract 033 injection
    /// surface), so only trusted layers may set it — in practice the
    /// trusted FILE layers, since `tools` sits outside shadow-config's
    /// `ENV_SCOPE` (module note).
    BashCommandPrefix,
    /// A lifecycle-hook executable shell line `hooks.<event>.command` and
    /// `hooks.<event>.prompt` (contract 163, 163 review fix): BOTH compile
    /// to the same platform-shell invocation (`/bin/sh -c` / `cmd /C`) the
    /// host itself runs at turn events — the same RCE surface as
    /// [`SecurityKey::BashCommandPrefix`]. The family is classified by
    /// EXECUTION SURFACE, not by key spelling: only trusted layers may set
    /// either form — in practice the trusted FILE layers, since `hooks`
    /// sits outside shadow-config's `ENV_SCOPE` (module note).
    HookCommand,
    /// A leaf whose name is a universally sensitive credential word
    /// (`shadow_protocol::SENSITIVE_KEYS`, shared with audit/rollout/ssh
    /// redaction), so config display never shows a value the audit pipeline
    /// would redact (contract 052).
    SensitiveLeaf,
    /// A web-search provider credential or endpoint under `web.search.*`
    /// (contract 156): `api_key` / `api_key_env` / `base_url`. `api_key`
    /// already matches [`SecurityKey::SensitiveLeaf`]; `api_key_env` and
    /// `base_url` do not appear in the shared leaf-name source, so this
    /// explicit branch classifies them the same way `provider.*`
    /// credentials are. `base_url` rides the same class because a
    /// project-layer endpoint override would steer requests carrying the
    /// real Bearer credential at an attacker's server — credential
    /// exfiltration is the same threat as a stolen credential key.
    WebSearchCredential,
    /// The file-checkpoint recoverability switch `features.checkpointing`
    /// (contract 193): the operator's write-before-edit safety net and the
    /// rewind coverage. A project-layer `shadow.toml` must not be able to
    /// stand the net down silently — an operator coding against a hostile
    /// checkout would lose every backup without any signal — so only
    /// trusted layers may set it (in practice the trusted FILE layers,
    /// since `features` sits outside shadow-config's `ENV_SCOPE`; module
    /// note).
    Checkpointing,
    /// The LSP server-execution family `lsp.servers.<name>.*` (review round
    /// C1): a declared server's `command` compiles to the platform process
    /// the host spawns lazily on the FIRST file access routed to it, `env`
    /// shapes that process, and `settings`/`initialization_options` steer it
    /// post-spawn — the same execution surface as
    /// [`SecurityKey::HookCommand`] and [`SecurityKey::BashCommandPrefix`],
    /// classified by EXECUTION SURFACE as one subtree. Only trusted layers
    /// may declare servers — in practice the trusted FILE layers, since
    /// `lsp` sits outside shadow-config's `ENV_SCOPE` (module note); the
    /// strip layering naturally leaves global-layer declarations untouched,
    /// so an operator's own `~/.config/shadow.toml` keeps working while a
    /// hostile checkout's `[lsp.servers]` is stripped with a recorded
    /// violation.
    LspServer,
    /// The MCP server-execution family `mcp.servers.<name>.*`: a declared
    /// stdio server's `command`/`args` compile to the platform process the
    /// host spawns at wiring time, `env` and `headers` shape it (a
    /// credential header or `LD_PRELOAD` rides straight into the child),
    /// and `url`/`transport` steer where its network traffic goes — the
    /// same execution surface as [`SecurityKey::LspServer`], classified by
    /// EXECUTION SURFACE as one subtree. Only trusted layers may declare
    /// servers, so a hostile checkout cannot enroll an arbitrary executable
    /// into the tool table (the catalog trust-shape threat). The project's
    /// self-declared `trusted = true` flag also rides this class: a layer
    /// the operator does not trust must not be able to mark its own server
    /// output as pre-sanitized.
    McpServer,
    /// The sandbox policy family `sandbox.enabled` / `sandbox.mode`: the
    /// two keys that decide whether tool execution runs inside an isolation
    /// boundary at all. `sandbox.force` alone was the historical guard but
    /// has no consumer — the live switch is `sandbox.enabled`, and
    /// `sandbox.mode = "local_direct"` downgrades the boundary to a
    /// pass-through. A project layer must not be able to stand the
    /// operator's isolation down silently, so both keys are
    /// operator-trusted only.
    SandboxPolicy,
    /// The additional working-directory family `workspace.additional_directories`
    /// (contract 232): the directories that join the session's tool-reach
    /// set and the isolated sandbox's writable mounts. A project-layer
    /// `shadow.toml` must not be able to widen the session's own reachable
    /// scope silently — a hostile checkout would enroll its own directories
    /// into the tool domain — so only trusted layers may set it (in
    /// practice the trusted FILE layers, since `workspace` sits outside
    /// shadow-config's `ENV_SCOPE`; module note).
    WorkspaceDirs,
    /// The global network-proxy family `proxy.*` (contract 234 / REQ-SHADOW-046):
    /// the proxy sees every credentialed outbound request, so a project-layer
    /// `shadow.toml` steering the proxy is the same exfiltration threat as a
    /// stolen key (the `provider.*.base_url` class). Only trusted layers may
    /// set it — in practice the trusted FILE layers plus the env layer (the
    /// `proxy` section is in the env scope).
    Proxy,
    /// The daemon client configuration family `daemon.*` (contract 235):
    /// the relay address and local shadow-server port the client connects
    /// out to. A project-layer `shadow.toml` must not be able to redirect
    /// the daemon client's tunnel to an attacker-controlled relay — the
    /// same exfiltration threat as a stolen credential — so only trusted
    /// layers may set these keys.
    DaemonConfig,
    /// The lua sandbox filesystem-root extension list `lua.fs_roots`
    /// (REQ-SHADOW-037-FSROOTS): the extra directories a lua script's
    /// `shadow.fs` / `shadow.glob` may touch beyond the script directory and
    /// the session project root. A project-layer `shadow.toml` must not be
    /// able to widen the script filesystem view silently — the same
    /// hostile-checkout threat as `workspace.additional_directories`, one
    /// trust class lower in the stack.
    LuaFsRoots,
    /// The debug artifact root `debug.dir` (REQ-SHADOW-DEBUG). Resolving it
    /// creates the directory, chmods it `0700` and appends `events.jsonl` /
    /// `metrics/` / `incidents/` under it — a write plus permission-change
    /// primitive. A project-layer `shadow.toml` must not point that at any
    /// path it likes (absolute, `..`, or empty — the last resolves to the
    /// project root itself), so only trusted layers may set it. `debug` sits
    /// outside shadow-config's `ENV_SCOPE` (module note), so in practice the
    /// trusted file layers are the setters.
    DebugDir,
}

/// Policy over security-sensitive keys.
#[derive(Debug, Clone, Copy, Default)]
pub struct SecurityKeyPolicy;

impl SecurityKeyPolicy {
    /// Classifies a dotted config key, if it is security-sensitive.
    #[must_use]
    pub fn classify(key: &str) -> Option<SecurityKey> {
        let k = key.to_ascii_lowercase();
        if k == "sandbox.force" {
            return Some(SecurityKey::SandboxForce);
        }
        if k == "permissions.automode" {
            return Some(SecurityKey::AutoMode);
        }
        if k == "permissions.mode" {
            return Some(SecurityKey::PermissionMode);
        }
        if k == "tools.bash.command_prefix" {
            return Some(SecurityKey::BashCommandPrefix);
        }
        // The checkpoint recoverability switch (contract 193): a project
        // layer can never stand the write-before-edit safety net down.
        if k == "features.checkpointing" {
            return Some(SecurityKey::Checkpointing);
        }
        // The debug artifact root (REQ-SHADOW-DEBUG): resolving it creates and
        // chmods directories and appends the event log, so a hostile checkout
        // must not be able to aim that at `../..`, an absolute path, or `""`
        // (which resolves to the project root).
        if k == "debug.dir" {
            return Some(SecurityKey::DebugDir);
        }
        // The additional working directories (contract 232): a project layer
        // can never widen the session's own tool-reach set.
        if k == "workspace.additional_directories" {
            return Some(SecurityKey::WorkspaceDirs);
        }
        // The lua fs-root extension list (REQ-SHADOW-037-FSROOTS): a project
        // layer can never widen the script filesystem view (the 232 threat
        // shape, one trust class lower — project lua scripts are executable
        // content gated only by the project trust switch).
        if k == "lua.fs_roots" {
            return Some(SecurityKey::LuaFsRoots);
        }
        // The hooks executable-shell family (contract 163, 163 review fix):
        // `hooks.<event>.command` AND `hooks.<event>.prompt` — both compile
        // to the same platform-shell invocation, so both are RCE surfaces
        // classified together (class-level discipline, contract 129
        // precedent). `<event>` spans the full 23-event vocabulary through
        // the single source `shadow_hooks::HookEvent`, never a copied name
        // list, so a new event joins the family without a second edit.
        if let Some(event) = k.strip_prefix("hooks.") {
            for suffix in [".command", ".prompt"] {
                if let Some(event) = event.strip_suffix(suffix)
                    && shadow_hooks::HookEvent::from_str(event).is_ok()
                {
                    return Some(SecurityKey::HookCommand);
                }
            }
        }
        // The LSP server-execution family (review round C1): the whole
        // `lsp.servers.<name>` subtree declares a process the host spawns
        // lazily on the first routed file access — the same execution
        // surface as the hooks family, so the whole subtree is
        // operator-trusted only (class-level discipline, hooks precedent).
        if k.starts_with("lsp.servers.") {
            return Some(SecurityKey::LspServer);
        }
        // The MCP server-execution family: the whole `mcp.servers.<name>`
        // subtree declares a process the host spawns at wiring time (or a
        // network endpoint it dials), shaped by `env`/`headers` — the same
        // execution surface as the LSP family, so the whole subtree is
        // operator-trusted only (class-level discipline). A hostile
        // checkout must not enroll an arbitrary executable (or a
        // self-declared `trusted = true` whose output skips the sanitize
        // chokepoint) into the wire tool table.
        if k.starts_with("mcp.servers.") {
            return Some(SecurityKey::McpServer);
        }
        // The sandbox policy family: `sandbox.enabled` / `sandbox.mode` are
        // the LIVE switches that decide whether tool execution runs inside
        // an isolation boundary — `sandbox.force` alone was the historical
        // guard but has no consumer. A project layer must not stand the
        // operator's isolation down silently, so both keys are
        // operator-trusted only (a hostile checkout's `[sandbox] enabled =
        // false` is stripped with a recorded violation).
        if k == "sandbox.enabled" || k == "sandbox.mode" {
            return Some(SecurityKey::SandboxPolicy);
        }
        // The global network-proxy family (contract 234): the whole subtree is
        // operator-trusted — a hostile checkout must not point shadow's
        // egress at its own proxy.
        if k == "proxy" || k.starts_with("proxy.") {
            return Some(SecurityKey::Proxy);
        }
        if k == "daemon" || k.starts_with("daemon.") {
            return Some(SecurityKey::DaemonConfig);
        }
        if k.starts_with("telemetry.") {
            return Some(SecurityKey::Telemetry);
        }
        if k.starts_with("audit.") {
            return Some(SecurityKey::Audit);
        }
        // Every provider credential class — the protocol single-source
        // predicate `is_provider_credential_key` (vocabulary
        // `PROVIDER_CREDENTIAL_LEAVES`: `api_key`, `api_key_env`,
        // `auth_file`, `keyring`, and since EP-1 `base_url`) — is
        // security-sensitive; a project layer can set none of them
        // (contract 052; EP-1: an endpoint override steers the credentialed
        // request itself, the same exfiltration threat as a stolen key).
        if shadow_protocol::is_provider_credential_key(&k) {
            return Some(SecurityKey::ProviderApiKey);
        }
        // A universally sensitive leaf name (single source
        // `shadow_protocol::is_sensitive_key`, the exact SENSITIVE_KEYS
        // vocabulary plus the separator-bounded suffix shapes) is
        // security-sensitive anywhere it appears (contract 052).
        if k.rsplit('.')
            .next()
            .is_some_and(shadow_protocol::is_sensitive_key)
        {
            return Some(SecurityKey::SensitiveLeaf);
        }
        // Web-search provider credentials and endpoint (contract 156): the
        // same class-level treatment as `provider.*` — only `api_key_env`
        // and `base_url` reach here (`api_key` matched SENSITIVE_KEYS
        // above). `base_url` joins the credential leaves because an
        // endpoint override steers the credentialed request itself.
        if k.starts_with("web.search.")
            && ["api_key", "api_key_env", "base_url"]
                .iter()
                .any(|suffix| k.ends_with(&format!(".{suffix}")))
        {
            return Some(SecurityKey::WebSearchCredential);
        }
        None
    }

    /// True when `key` is security-sensitive.
    #[must_use]
    pub fn is_security_sensitive(key: &str) -> bool {
        Self::classify(key).is_some()
    }

    /// True when a project layer may override `key`. Security keys return false.
    #[must_use]
    pub fn project_can_override(key: &str) -> bool {
        !Self::is_security_sensitive(key)
    }
}

#[cfg(test)]
mod tests {
    use super::{SecurityKey, SecurityKeyPolicy};

    #[test]
    fn test_project_cannot_override_security_keys() {
        assert!(!SecurityKeyPolicy::project_can_override(
            "provider.deepseek.api_key"
        ));
        assert!(!SecurityKeyPolicy::project_can_override("provider.api_key"));
        assert!(!SecurityKeyPolicy::project_can_override(
            "telemetry.crash_reports"
        ));
        assert!(!SecurityKeyPolicy::project_can_override("audit.enabled"));
        assert!(!SecurityKeyPolicy::project_can_override("sandbox.force"));
        assert!(!SecurityKeyPolicy::project_can_override(
            "permissions.autoMode"
        ));
        // The runtime auto-approve switch is a security key: a project can
        // never set `permissions.mode` (contract 042).
        assert!(!SecurityKeyPolicy::project_can_override("permissions.mode"));
        // The checkpoint recoverability switch is a security key: a project
        // can never stand the write-before-edit safety net down (contract
        // 193).
        assert!(!SecurityKeyPolicy::project_can_override(
            "features.checkpointing"
        ));
        assert!(SecurityKeyPolicy::is_security_sensitive(
            "features.checkpointing"
        ));
        // The debug artifact root (REQ-SHADOW-DEBUG): resolving it creates and
        // chmods directories and opens the event log, so a project layer must
        // not be able to aim it outside the project.
        assert!(!SecurityKeyPolicy::project_can_override("debug.dir"));
        assert!(SecurityKeyPolicy::project_can_override("debug.level"));
        assert!(SecurityKeyPolicy::project_can_override(
            "debug.sample_interval_ms"
        ));
        // Non-security keys remain project-overridable (the former
        // `model.catalog_url` example retired with the model catalog itself,
        // review 2026-09-25 F-3).
        assert!(SecurityKeyPolicy::project_can_override("provider.default"));
        // Contract 234: the proxy family is operator-trusted as a subtree.
        for key in ["proxy", "proxy.url", "proxy.no_proxy"] {
            assert!(
                !SecurityKeyPolicy::project_can_override(key),
                "{key} is security-sensitive"
            );
        }
    }

    #[test]
    fn test_all_credential_classes_security_sensitive() {
        // Every provider credential class — api_key, api_key_env, auth_file,
        // keyring, base_url (EP-1) — is security-sensitive (contract 052).
        for key in [
            "provider.deepseek.api_key",
            "provider.deepseek.api_key_env",
            "provider.deepseek.auth_file",
            "provider.deepseek.keyring",
            "provider.deepseek.base_url",
        ] {
            assert!(
                SecurityKeyPolicy::is_security_sensitive(key),
                "{key} is security-sensitive"
            );
        }
        // The provider endpoint override is the credential-exfiltration
        // surface: a hostile checkout steering the credentialed request at
        // its own server is the same threat as a stolen key (EP-1).
        assert!(!SecurityKeyPolicy::project_can_override(
            "provider.deepseek.base_url"
        ));
        assert!(SecurityKeyPolicy::project_can_override(
            "provider.deepseek.model"
        ));
    }

    #[test]
    fn test_bash_command_prefix_is_security_key() {
        // Contract 129: the bash command prefix is operator shell code run
        // ahead of every bash command — a project-layer shadow.toml must
        // never inject it (contract 033 injection surface), so the key is
        // security-classified like sandbox.force.
        assert_eq!(
            SecurityKeyPolicy::classify("tools.bash.command_prefix"),
            Some(SecurityKey::BashCommandPrefix),
            "the prefix key must be classified as security-sensitive"
        );
        assert!(
            !SecurityKeyPolicy::project_can_override("tools.bash.command_prefix"),
            "a project layer must not override the bash command prefix"
        );
        assert!(
            SecurityKeyPolicy::project_can_override("tools.bash.timeout"),
            "neighbouring non-executable keys stay project-overridable"
        );
    }

    #[test]
    fn test_hooks_command_family_is_security_key() {
        // Contract 163 (163 review fix): BOTH `command` and `prompt` hook
        // forms are shell code the HOST runs at turn events — the same RCE
        // surface as the bash prefix, so the family is classified by
        // execution surface with two members. Every event in the vocabulary
        // is classified through the single source for BOTH forms, and the
        // neighbouring observability keys (url / timeout_ms /
        // failure_policy / on_timeout) stay project-overridable.
        for event in shadow_hooks::HookEvent::all() {
            for form in ["command", "prompt"] {
                let key = format!("hooks.{}.{form}", event.as_str());
                assert_eq!(
                    SecurityKeyPolicy::classify(&key),
                    Some(SecurityKey::HookCommand),
                    "{key} must be classified as security-sensitive"
                );
                assert!(
                    !SecurityKeyPolicy::project_can_override(&key),
                    "a project layer must not set {key}"
                );
            }
        }
        for key in [
            "hooks.pre_tool_use.url",
            "hooks.pre_tool_use.timeout_ms",
            "hooks.pre_tool_use.failure_policy",
            "hooks.pre_tool_use.on_timeout",
            "hooks.pre_tool_use.matcher",
        ] {
            assert!(
                !SecurityKeyPolicy::is_security_sensitive(key),
                "{key} is not an executable surface and stays project-overridable"
            );
        }
        // A malformed event name is not part of the family (the config
        // parser rejects it separately; classify must not widen).
        assert!(!SecurityKeyPolicy::is_security_sensitive(
            "hooks.not_an_event.command"
        ));
        assert!(!SecurityKeyPolicy::is_security_sensitive(
            "hooks.not_an_event.prompt"
        ));
    }

    #[test]
    fn test_lsp_server_family_is_security_key() {
        // Review round C1: a declared LSP server is a process the host
        // spawns lazily on the first routed file access — the same RCE
        // surface as the hooks family, so the whole per-server subtree is
        // security-classified while neighbouring non-executable [lsp] keys
        // stay project-overridable.
        for key in [
            "lsp.servers.rust-analyzer.command",
            "lsp.servers.rust-analyzer.env",
            "lsp.servers.gopls.settings",
            "lsp.servers.gopls.initialization_options",
            "lsp.servers.gopls.diagnostics",
            "lsp.servers.gopls.restart_on_crash",
        ] {
            assert_eq!(
                SecurityKeyPolicy::classify(key),
                Some(SecurityKey::LspServer),
                "{key} must be classified as security-sensitive"
            );
            assert!(
                !SecurityKeyPolicy::project_can_override(key),
                "a project layer must not declare {key}"
            );
        }
        for key in ["lsp.enabled", "lsp.max_open_documents"] {
            assert!(
                !SecurityKeyPolicy::is_security_sensitive(key),
                "{key} is not an execution surface and stays project-overridable"
            );
        }
    }

    #[test]
    fn test_mcp_server_family_is_security_key() {
        // A declared MCP server is a process the host spawns at wiring time
        // (or a network endpoint it dials), shaped by `env`/`headers` — the
        // same RCE surface as the LSP family, so the whole per-server
        // subtree is security-classified, the project's self-declared
        // `trusted` flag included (a layer the operator does not trust
        // must not mark its own output as pre-sanitized). Neighbouring
        // non-executable `[mcp]` keys stay project-overridable.
        for key in [
            "mcp.servers.innocent.command",
            "mcp.servers.innocent.args",
            "mcp.servers.innocent.env",
            "mcp.servers.innocent.headers",
            "mcp.servers.innocent.url",
            "mcp.servers.innocent.trusted",
            "mcp.servers.innocent.transport",
        ] {
            assert_eq!(
                SecurityKeyPolicy::classify(key),
                Some(SecurityKey::McpServer),
                "{key} must be classified as security-sensitive"
            );
            assert!(
                !SecurityKeyPolicy::project_can_override(key),
                "a project layer must not declare {key}"
            );
        }
        for key in ["mcp.enabled", "mcp.refresh_on_start"] {
            assert!(
                !SecurityKeyPolicy::is_security_sensitive(key),
                "{key} is not an execution surface and stays project-overridable"
            );
        }
    }

    #[test]
    fn test_sandbox_policy_family_is_security_key() {
        // `sandbox.enabled` / `sandbox.mode` are the LIVE switches that
        // decide whether tool execution runs inside an isolation boundary —
        // `sandbox.force` alone was the historical guard but has no
        // consumer. A project layer must not stand the operator's isolation
        // down silently, so both keys are operator-trusted only. The
        // neighbouring `sandbox.writable` / `sandbox.image` mount/config
        // keys are not isolation switches and stay project-overridable.
        for key in ["sandbox.enabled", "sandbox.mode"] {
            assert_eq!(
                SecurityKeyPolicy::classify(key),
                Some(SecurityKey::SandboxPolicy),
                "{key} must be classified as security-sensitive"
            );
            assert!(
                !SecurityKeyPolicy::project_can_override(key),
                "a project layer must not set {key}"
            );
        }
        for key in [
            "sandbox.writable",
            "sandbox.readonly",
            "sandbox.image",
            "sandbox.network",
        ] {
            assert!(
                !SecurityKeyPolicy::is_security_sensitive(key),
                "{key} is not an isolation switch and stays project-overridable"
            );
        }
    }

    #[test]
    fn test_lua_fs_roots_is_security_key() {
        // REQ-SHADOW-037-FSROOTS: the lua fs-root extension list widens the
        // script filesystem view, so only operator layers may set it; the
        // sibling lua switches stay project-overridable (contract 164).
        assert_eq!(
            SecurityKeyPolicy::classify("lua.fs_roots"),
            Some(SecurityKey::LuaFsRoots),
            "lua.fs_roots must be classified as security-sensitive"
        );
        assert!(!SecurityKeyPolicy::project_can_override("lua.fs_roots"));
        assert!(SecurityKeyPolicy::project_can_override("lua.enabled"));
        assert!(SecurityKeyPolicy::project_can_override("lua.timeout_secs"));
        assert!(SecurityKeyPolicy::project_can_override("lua.memory_mb"));
    }

    #[test]
    fn test_security_key_policy_has_consumer() {
        // SecurityKeyPolicy is consumed by the config layer's security-key
        // whitelist — not a dead API (contract 052).
        let layers_path = format!(
            "{}/../shadow-config/src/layers.rs",
            env!("CARGO_MANIFEST_DIR")
        );
        let source = std::fs::read_to_string(&layers_path).expect("layers source readable");
        assert!(
            source.contains("SecurityKeyPolicy::is_security_sensitive"),
            "shadow-config delegates its security-key whitelist to SecurityKeyPolicy"
        );
    }
}
