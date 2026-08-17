//! `shadow` binary library surface (contract 009).
//!
//! Three modes share one agent core and event model:
//! - `shadow` (bare) — interactive TUI
//! - `shadow run "<prompt>" [--json]` — one-shot headless
//! - `shadow rpc` — JSON-RPC 2.0 over stdio
//! - `shadow serve --addr` — remote control server (contract 029)
//!
//! stdout keeps data; progress and interactive output go to stderr.

pub mod interactive;
pub mod rpc;
pub mod run;
pub mod serve;

use std::io::Write as _;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// shadow — a lightweight agent harness.
#[derive(Debug, Parser)]
#[command(name = "shadow", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Resume an existing session by id (applies to run / interactive).
    #[arg(long, global = true)]
    resume: Option<String>,

    /// Intercept operations that would require approval (never auto-approve;
    /// contract 032 one-shot trust override).
    #[arg(long, global = true)]
    no_approve: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run a one-shot headless prompt.
    Run {
        /// The prompt to execute.
        prompt: String,
        /// Emit a structured JSON report on stdout.
        #[arg(long)]
        json: bool,
        /// Replay a recorded transcript fixture instead of calling a provider.
        #[arg(long)]
        fixture: Option<String>,
    },
    /// Serve JSON-RPC 2.0 over stdio.
    Rpc,
    /// Serve the remote control server (WS + Web UI, contract 029).
    Serve {
        /// Listen address (`127.0.0.1:0` picks an ephemeral port).
        #[arg(long, default_value = "127.0.0.1:8917")]
        addr: std::net::SocketAddr,
    },
    /// Show the effective configuration (secrets redacted).
    Config,
    /// Run environment / configuration health checks.
    Doctor,
    /// Reload configuration from disk.
    Reload,
}

/// Writes a data line to stdout.
pub fn out(line: impl std::fmt::Display) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
}

/// Writes a progress / diagnostic line to stderr.
pub fn err_out(line: impl std::fmt::Display) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
}

/// Dispatches one parsed invocation. The binary `main` delegates here so
/// integration tests can drive the same dispatch path.
pub async fn dispatch(cli: Cli) -> ExitCode {
    match cli.command {
        None => interactive::run(cli.resume, cli.no_approve).await,
        Some(Command::Run {
            prompt,
            json,
            fixture,
        }) => run::run(prompt, json, fixture, cli.resume, cli.no_approve).await,
        Some(Command::Rpc) => {
            if cli.resume.is_some() {
                err_out("shadow: --resume is not supported in rpc mode");
                return ExitCode::from(2);
            }
            rpc::run(cli.no_approve).await
        }
        Some(Command::Serve { addr }) => {
            if cli.resume.is_some() || cli.no_approve {
                err_out("shadow: --resume / --no-approve are not supported in serve mode");
                return ExitCode::from(2);
            }
            serve::run(addr).await
        }
        Some(Command::Config) => {
            if cli.resume.is_some() || cli.no_approve {
                err_out("shadow: --resume / --no-approve are not supported in config mode");
                return ExitCode::from(2);
            }
            config_cmd()
        }
        Some(Command::Doctor) => {
            if cli.resume.is_some() || cli.no_approve {
                err_out("shadow: --resume / --no-approve are not supported in doctor mode");
                return ExitCode::from(2);
            }
            doctor_cmd()
        }
        Some(Command::Reload) => {
            if cli.resume.is_some() || cli.no_approve {
                err_out("shadow: --resume / --no-approve are not supported in reload mode");
                return ExitCode::from(2);
            }
            reload_cmd()
        }
    }
}

/// Builds the shared permission model for this invocation, applying the
/// `--no-approve` session override, the configured `permissions.mode` and the
/// explicit `.rules` layer (contract 032 / 035 / 042).
///
/// `mode = "never"` intercepts would-ask commands as denials (equivalent to
/// `--no-approve`), `mode = "allow"` auto-approves classified commands, and
/// the default `ask` keeps the layered approval flow. `rules` carries the
/// explicit `allow` / `deny` / network rules loaded from `shadow.rules`.
#[must_use]
pub fn permission_model(
    no_approve: bool,
    mode: &str,
    rules: shadow_execpolicy::rules::RuleFile,
) -> shadow_execpolicy::PermissionModel {
    let policy = match mode {
        "allow" => shadow_execpolicy::ApprovalPolicy::Never,
        _ => shadow_execpolicy::ApprovalPolicy::Ask,
    };
    let mut model = shadow_execpolicy::PermissionModel::new(policy, rules);
    model.set_no_approve(no_approve || mode == "never");
    model
}

/// Loads the explicit `.rules` layer from `<cwd>/shadow.rules`, if present
/// (contract 042). A present-but-unreadable / malformed rules file is an
/// error: silently ignoring deny rules would weaken the policy.
///
/// # Errors
///
/// Returns an error when the file exists but cannot be read or parsed.
pub(crate) fn load_rules(
    cwd: &std::path::Path,
) -> Result<shadow_execpolicy::rules::RuleFile, String> {
    let path = cwd.join("shadow.rules");
    if !path.exists() {
        return Ok(shadow_execpolicy::rules::RuleFile::default());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("invalid {}: {e}", path.display()))
}

/// Whether the current project is trusted (`projectTrust`, contract 042).
///
/// `run` / `rpc` wire [`shadow_config::ConfigLoader::with_project_trust`] from
/// this determination. The operator (never the project file) decides trust via
/// the `SHADOW_TRUST_PROJECT` environment variable; the default is untrusted,
/// which keeps untrusted project instructions stripped.
#[must_use]
pub fn project_trusted_from_env(env: &dyn shadow_config::EnvSource) -> bool {
    env.get("SHADOW_TRUST_PROJECT").is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Builds the sandbox gate from the effective configuration (contract 032
/// tool-execution routing).
///
/// `sandbox.enabled = false` (the default) yields no gate: tools run as
/// plain local subprocesses (`local_direct`). An enabled sandbox resolves
/// its mode from `sandbox.mode` (`local_direct` | `bubblewrap` | `container`)
/// with `sandbox.writable` / `sandbox.readonly` mounts and `sandbox.image`
/// for container mode; initialization failure is surfaced explicitly — the
/// sandbox never silently degrades to an unsafe mode.
pub(crate) async fn sandbox_gate(
    config: Option<&shadow_config::Config>,
) -> Result<Option<std::sync::Arc<dyn shadow_core::tools::SandboxGate>>, String> {
    let Some(config) = config else {
        return Ok(None);
    };
    if !config.sandbox_enabled() {
        return Ok(None);
    }
    let mode_str = config.get_str("sandbox.mode").unwrap_or("local_direct");
    let mode = match mode_str {
        "local_direct" => shadow_sandbox::Mode::LocalDirect,
        "bubblewrap" => shadow_sandbox::Mode::Bubblewrap,
        "container" => shadow_sandbox::Mode::Container,
        other => {
            return Err(format!(
                "sandbox.mode `{other}` is not one of local_direct | bubblewrap | container"
            ));
        }
    };
    let sandbox_config = shadow_sandbox::SandboxConfig {
        mode,
        writable: config
            .get_string_array("sandbox.writable")
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect(),
        readonly: config
            .get_string_array("sandbox.readonly")
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect(),
        image: config.get_str("sandbox.image").map(str::to_owned),
        no_approve: bool::default(),
    };
    let sandbox = shadow_sandbox::Sandbox::init(sandbox_config)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Some(std::sync::Arc::new(
        shadow_sandbox::CoreSandboxGate::new(sandbox),
    )))
}

/// Prints the effective redacted configuration.
fn config_cmd() -> ExitCode {
    match crate::run::load_config() {
        Ok(config) => {
            let value = config.redacted_json();
            let rendered = serde_json::to_string_pretty(&value).expect("config serializes");
            out(rendered);
            ExitCode::SUCCESS
        }
        Err(e) => {
            err_out(format!("shadow: config error: {e}"));
            ExitCode::from(2)
        }
    }
}

/// Runs environment / configuration health checks.
fn doctor_cmd() -> ExitCode {
    let mut ok = true;
    match crate::run::load_config() {
        Ok(config) => {
            let provider = config.default_provider().unwrap_or("deepseek").to_owned();
            out(format!("config: ok (default provider: {provider})"));
            // Credential truth comes from the FULL resolver chain (inline →
            // env → auth file), not just `config.api_key()` which only sees
            // inline/env-declared keys (contract 048).
            match crate::run::resolve_provider_key(Some(&config), &provider) {
                Ok(Some(_)) => out(format!("credentials: ok ({provider} configured)")),
                Ok(None) => {
                    out(format!(
                        "credentials: missing API key for {provider} (set env or auth file)"
                    ));
                    ok = false;
                }
                Err(e) => {
                    out(format!("credentials: error for {provider}: {e}"));
                    ok = false;
                }
            }
        }
        Err(e) => {
            out(format!("config: error: {e}"));
            ok = false;
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// Reloads configuration from disk (contract 019 manual `/reload` path).
///
/// Re-validates the config layers and re-scans the skill directories,
/// reporting the change summary and warning when the reload requires a
/// cache-prefix rebuild (so a break is attributed, never silent).
///
/// The diff is computed against the fingerprints PERSISTED by the previous
/// reload (contract 080): a one-shot process has no in-memory baseline, so
/// comparing two views of the same discovery always reported 0/0/0. The
/// baseline lives in `<project>/.shadow/reload-fingerprints.json` (atomic
/// write), never in the frozen shadow.toml schema. The skills trust gate
/// consumes the effective config's `projectTrust` instead of an unconditional
/// literal (contract 080): an untrusted project's `.shadow/skills/**` is not
/// discovered, while global skills stay available.
fn reload_cmd() -> ExitCode {
    let config = match crate::run::load_config() {
        Ok(config) => config,
        Err(e) => {
            err_out(format!("shadow: reload failed: {e}"));
            return ExitCode::from(2);
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let trusted = config.project_trusted();
    let (skills, errors) =
        shadow_skills::SkillLoader::new(&cwd, skills_global_dir(), trusted).discover();
    for error in &errors {
        // Discovery distinguishes two families: parse rejection (invalid
        // frontmatter) and unreadable manifests (exists but IO-failed). Both
        // surface on stderr with the `shadow: skill` prefix family —
        // neither is silently dropped (contract 086).
        if let Some((path, detail)) = error.split_once(": unreadable: ") {
            err_out(format!("shadow: skill unreadable: {path}: {detail}"));
        } else {
            err_out(format!("shadow: skill rejected: {error}"));
        }
    }
    // The candidate feeds `reload_skills`, which re-parses the FULL document
    // (frontmatter included); passing the stripped body would fail every
    // skill with "missing frontmatter". A skill that cannot be READ after
    // discovery (permissions changed, TOCTOU disappearance) is reported and
    // SKIPPED — an empty-string fingerprint must not pollute the persisted
    // baseline (contract 086); the file rejoins the diff once readable again.
    let mut unreadable = false;
    let mut candidates = Vec::with_capacity(skills.len());
    for skill in &skills {
        match std::fs::read_to_string(&skill.source_path) {
            Ok(content) => candidates.push((skill.source_path.clone(), content)),
            Err(e) => {
                unreadable = true;
                err_out(format!(
                    "shadow: skill unreadable: {}: {e}",
                    skill.source_path.display()
                ));
            }
        }
    }
    let old_entries = read_reload_baseline(&cwd);
    match shadow_config::reload::reload_skills(&old_entries, &candidates) {
        Ok((new_entries, report)) => {
            if let Err(e) = write_reload_baseline(&cwd, &new_entries) {
                err_out(format!("shadow: reload baseline not persisted: {e}"));
            }
            out(report.summary_text());
            if report.prefix_rebuild() {
                let attributed = report.attributed().join(", ");
                err_out(format!(
                    "shadow: cache prefix rebuild required (changed: {attributed})"
                ));
            }
            out("config reloaded");
            if errors.is_empty() && !unreadable {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(e) => {
            err_out(format!("shadow: reload failed: {e}"));
            ExitCode::from(2)
        }
    }
}

/// The persisted reload baseline path inside the project's shadow directory.
fn reload_baseline_path(project: &std::path::Path) -> std::path::PathBuf {
    project.join(".shadow").join("reload-fingerprints.json")
}

/// Reads the previous reload's fingerprints; a missing file is an empty
/// baseline (the first reload reports everything as added).
fn read_reload_baseline(project: &std::path::Path) -> Vec<(String, u64)> {
    let Ok(raw) = std::fs::read_to_string(reload_baseline_path(project)) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Persists the fingerprints atomically (temp file + rename) so a crash never
/// leaves a torn baseline.
fn write_reload_baseline(
    project: &std::path::Path,
    entries: &[(String, u64)],
) -> std::io::Result<()> {
    let path = reload_baseline_path(project);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string(entries).map_err(std::io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, body.as_bytes())?;
    std::fs::rename(&temp, &path)
}

/// The platform global skills directory, mirroring the global config
/// directory convention (`~/.config/shadow/skills`, platform-adjusted).
fn skills_global_dir() -> std::path::PathBuf {
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("APPDATA")
            .map(std::path::PathBuf::from)
            .or_else(|_| {
                std::env::var("USERPROFILE").map(|profile| {
                    std::path::PathBuf::from(profile)
                        .join("AppData")
                        .join("Roaming")
                })
            })
            .unwrap_or_else(|_| std::path::PathBuf::from("."));
        base.join("shadow").join("skills")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let base = std::env::var("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|_| {
                std::env::var("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
            })
            .unwrap_or_else(|_| std::path::PathBuf::from("."));
        base.join("shadow").join("skills")
    }
}
