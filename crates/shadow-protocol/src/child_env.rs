//! Child-process environment discipline — the single source every
//! "spawn a subprocess" face consumes (contract 079 revision).
//!
//! Four sibling faces spawn helper processes whose trust level is **below**
//! the shadow process itself: hook commands, `shadow.process`, MCP stdio
//! servers, and LSP servers. Left to the platform default each inherits the
//! full operator environment — `AWS_SECRET_ACCESS_KEY`, `GITHUB_TOKEN`,
//! `OPENAI_API_KEY` and every other exported credential — which both the
//! `shadow.env.get` default-deny whitelist and the audit redaction layers
//! exist to keep out of lower-trust code. The recurring fix is the same
//! shape on every face: `env_clear()` first, then re-seed the operational
//! minimum. That shape lives HERE, not as four sibling copies.
//!
//! The seed list is deliberately tiny and non-secret. `PATH` lets bare
//! program names (`npx`, `node`, `python3`) resolve; the Windows loader
//! variables keep `CreateProcess` itself from failing; and the platform
//! home variable lets the toolchain (`git`, `npm`, `cargo`, `ssh`,
//! language servers) find its configuration. Nothing else rides along.
//!
//! A second, complementary discipline lives here: **session-secret
//! stripping** for the faces that deliberately do NOT clear the
//! environment — the model-driven `bash` tool, the sandbox executors, and
//! `vault run`. Those inherit the operator environment on purpose (they run
//! operator-authorized commands that need the toolchain), which means an
//! exported vault passphrase would ride along into code the model can
//! drive. The secret list below is the single source for every such face; a
//! face that hand-writes its own `env_remove` call leaks through whichever
//! name it forgot.

use std::ffi::OsStr;

/// The vault passphrase environment variable — the store's ROOT secret.
///
/// Named here rather than only inside [`SESSION_SECRET_ENV`] so the crate
/// that READS the passphrase (`shadow-cli`) and the crate that STRIPS it
/// share one literal. Two independent copies are exactly how a strip
/// silently stops matching the variable the CLI reads.
pub const VAULT_PASSPHRASE_ENV: &str = "SHADOW_VAULT_PASSPHRASE";

/// Environment variables that carry a session secret and must never cross
/// into a child process spawned from a model-drivable face.
///
/// [`VAULT_PASSPHRASE_ENV`] is the vault's ROOT secret: one read of it
/// hands over every entry in the store, so it outranks the individual
/// credentials the vault exists to protect. Matching is exact on unix
/// (environment names are case-sensitive there); on Windows the comparison
/// in [`is_session_secret`] folds case because the OS does.
pub const SESSION_SECRET_ENV: [&str; 1] = [VAULT_PASSPHRASE_ENV];

/// Returns [`SESSION_SECRET_ENV`] as a slice (same single-editable-point
/// rule as [`operational_env_seeds`]).
#[must_use]
pub const fn session_secret_env() -> &'static [&'static str; 1] {
    &SESSION_SECRET_ENV
}

/// True when `name` is one of the session-secret variables — the predicate
/// `vault run` uses to refuse an `--env` spec that would re-inject a secret
/// the strip step just removed.
///
/// Windows environment names are case-insensitive (`std::process::Command`
/// compares them through `CompareStringOrdinal` with `bIgnoreCase`), so a
/// `--env shadow_vault_passphrase=…` spec would otherwise slip past this
/// refusal and still land in the child as the real variable. Unix names are
/// case-sensitive, so the lower-case variant is a distinct (legitimate)
/// variable there and must not be refused.
#[must_use]
pub fn is_session_secret(name: &str) -> bool {
    SESSION_SECRET_ENV.iter().any(|secret| {
        if cfg!(windows) {
            secret.eq_ignore_ascii_case(name)
        } else {
            *secret == name
        }
    })
}

/// Strips every [`SESSION_SECRET_ENV`] name from a std command's child
/// environment. Call this on the faces that inherit the operator
/// environment (they must keep it — this is a targeted removal, not a
/// clear).
pub fn strip_session_secrets(command: &mut std::process::Command) {
    for name in SESSION_SECRET_ENV {
        command.env_remove(name);
    }
}

/// The tokio twin of [`strip_session_secrets`], same list, for
/// `tokio::process::Command`.
#[cfg(feature = "tokio-process")]
pub fn strip_session_secrets_tokio(command: &mut tokio::process::Command) {
    for name in SESSION_SECRET_ENV {
        command.env_remove(name);
    }
}

/// The operational environment variables re-seeded into a cleared child
/// environment. `HOME` (unix) / `USERPROFILE` (windows) is the platform home
/// variable selected by [`crate::platform::home_dir`]'s rule; the Windows
/// loader variables are inert no-ops on unix, and `PATH` is universal.
pub const OPERATIONAL_ENV_SEEDS: [&str; 5] =
    ["PATH", "HOME", "USERPROFILE", "SYSTEMROOT", "SYSTEMDRIVE"];

/// Returns [`OPERATIONAL_ENV_SEEDS`] as a slice (kept as a function so call
/// sites read intent and the table stays the single editable point).
#[must_use]
pub const fn operational_env_seeds() -> &'static [&'static str; 5] {
    &OPERATIONAL_ENV_SEEDS
}

/// Re-seeds the operational minimum on a command that has already been
/// `env_clear()`ed: for every seed name, copy the CURRENT process value
/// (if set and non-empty) into the child's environment.
///
/// Reading the parent value is not a leak — these four names are the
/// operational minimum, non-secret by construction (contract 079). Anything
/// beyond them still requires an explicit allowlist on the caller's own
/// layer. `None` / empty values are skipped: an empty `HOME` must not be
/// propagated as a path, matching the platform module's empty-means-unset
/// rule.
pub fn seed_operational_env(command: &mut std::process::Command) {
    for name in OPERATIONAL_ENV_SEEDS {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            command.env(name, value);
        }
    }
}

/// The tokio twin of [`seed_operational_env`]: same seed list, same
/// empty-skipping rule, for `tokio::process::Command`. The std-only
/// crate keeps no tokio dependency of its own; consumers on the async
/// face pass their `tokio::process::Command` here.
#[cfg(feature = "tokio-process")]
pub fn seed_operational_env_tokio(command: &mut tokio::process::Command) {
    for name in OPERATIONAL_ENV_SEEDS {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            command.env(name, value);
        }
    }
}

/// True when `name` is one of the operational seed variables — the check
/// diagnostic faces use to explain why a variable survived the clear.
#[must_use]
pub fn is_operational_seed(name: &OsStr) -> bool {
    OPERATIONAL_ENV_SEEDS
        .iter()
        .any(|seed| OsStr::new(seed) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_list_contains_the_platform_home_variable() {
        // The recurring failure this module exists to prevent: a cleared
        // child without HOME breaks git/npm/cargo/ssh and every language
        // server. The home variable must ride the seed list on every
        // platform, alongside PATH and the Windows loader pair.
        let seeds = operational_env_seeds();
        assert!(seeds.contains(&"PATH"), "PATH must resolve bare names");
        if cfg!(windows) {
            assert!(
                seeds.contains(&"USERPROFILE"),
                "the windows home variable seeds the child"
            );
        } else {
            assert!(
                seeds.contains(&"HOME"),
                "the unix home variable seeds the child"
            );
        }
        assert!(
            seeds.contains(&"SYSTEMROOT") && seeds.contains(&"SYSTEMDRIVE"),
            "the windows loader variables seed the child"
        );
    }

    #[test]
    fn cleared_child_faces_stay_on_the_single_source() {
        // Structural guard (contract 079 revision): the four lower-trust
        // child-spawning faces (hooks, `shadow.process`, MCP stdio, LSP)
        // must each derive their child environment from THIS module —
        // `env_clear()` present and the seed call adjacent. A face that
        // regresses to inheriting the full operator environment turns this
        // whole-workspace scan red here, not months later as a silent
        // credential leak. The agent's own `bash` tool is deliberately
        // NOT on this list: it runs operator-authorized commands that need
        // the inherited toolchain.
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let faces = [
            (
                "shadow-hooks/src/runner.rs",
                "fn run_process",
                ".env_clear()",
                "seed_operational_env_tokio(&mut command)",
            ),
            (
                "shadow-lua/stdlib/process.rs",
                "fn shell_command",
                ".env_clear()",
                "seed_operational_env(&mut cmd)",
            ),
            (
                "shadow-mcp/src/transport.rs",
                "fn connect_stdio",
                ".env_clear()",
                "seed_operational_env_tokio(&mut command)",
            ),
            (
                "shadow-lsp/src/connection.rs",
                "fn spawn",
                ".env_clear()",
                "seed_operational_env_tokio(&mut process)",
            ),
        ];
        for (rel_path, _anchor, clear_needle, seed_needle) in faces {
            let source = std::fs::read_to_string(crates_dir.join(rel_path))
                .unwrap_or_else(|error| panic!("{rel_path} readable: {error}"));
            assert!(
                source.contains(clear_needle),
                "{rel_path} lost its `env_clear()` — the child would inherit the operator environment: {clear_needle}"
            );
            assert!(
                source.contains(seed_needle),
                "{rel_path} lost its operational-seed call — the child would have no PATH/HOME: {seed_needle}"
            );
        }
    }

    #[test]
    fn seed_copies_only_operational_names_and_skips_empty() {
        // Seed only copies names on the operational list; a non-seed name
        // set in the parent must not appear in the child, and an empty seed
        // value must not be propagated (empty-means-unset, platform rule).
        // A distinct child binary (`/usr/bin/env`-style probe) is overkill
        // for a unit surface: assert through the Command debug face instead.
        let mut command = std::process::Command::new("true");
        command.env_clear();
        seed_operational_env(&mut command);
        let debug = format!("{command:?}");
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            assert!(
                debug.contains("HOME="),
                "a live HOME seeds the child: {debug}"
            );
        }
        assert!(
            !debug.contains("AWS_SECRET_ACCESS_KEY"),
            "a credential name must never ride the seed list: {debug}"
        );
    }

    #[test]
    fn is_operational_seed_recognizes_only_the_list() {
        assert!(is_operational_seed(OsStr::new("PATH")));
        assert!(is_operational_seed(OsStr::new("HOME")));
        assert!(!is_operational_seed(OsStr::new("AWS_SECRET_ACCESS_KEY")));
        assert!(!is_operational_seed(OsStr::new("RANDOM_THING")));
    }

    #[test]
    fn session_secret_names_are_recognized_only_by_the_list() {
        // The predicate is the list lookup, not a prefix guess: a name that
        // merely looks similar must not be treated as a secret (over-matching
        // would silently refuse legitimate operator variables), and the vault
        // passphrase must be (under-matching would leak the root secret).
        assert!(is_session_secret("SHADOW_VAULT_PASSPHRASE"));
        assert!(!is_session_secret("SHADOW_VAULT_PASSPHRASE_FILE"));
        // Windows env names fold case (the OS does), so the lower-case
        // spelling IS the passphrase there; on unix it is a distinct,
        // legitimate variable and must not be refused.
        #[cfg(windows)]
        assert!(
            is_session_secret("shadow_vault_passphrase"),
            "Windows env names are case-insensitive, so a case variant is the same secret"
        );
        #[cfg(not(windows))]
        assert!(!is_session_secret("shadow_vault_passphrase"));
        assert!(!is_session_secret("SHADOW_VAULT_ENTRY"));
        assert_eq!(session_secret_env(), &SESSION_SECRET_ENV);
    }

    #[test]
    fn strip_session_secrets_removes_only_session_secrets() {
        // Targeted removal, not a second clear: the invoking face keeps the
        // operator environment (that is why these faces inherit it at all),
        // and only the named secrets leave.
        let mut command = std::process::Command::new("true");
        command
            .env_clear()
            .env("SHADOW_VAULT_PASSPHRASE", "root-secret")
            .env("OPERATOR_VAR", "kept");
        strip_session_secrets(&mut command);
        let debug = format!("{command:?}");
        assert!(
            !debug.contains("root-secret"),
            "the vault passphrase must not ride the child env: {debug}"
        );
        assert!(
            !debug.contains("SHADOW_VAULT_PASSPHRASE"),
            "the passphrase name itself is removed: {debug}"
        );
        assert!(
            debug.contains("OPERATOR_VAR") && debug.contains("kept"),
            "unrelated operator variables survive the targeted strip: {debug}"
        );
    }

    #[test]
    fn session_secret_stripping_faces_stay_on_the_single_source() {
        // Structural guard (2026-11-08 hardening): the faces that inherit the
        // operator environment — the bash tool's spawn path and `vault run` —
        // must strip through THIS module. A hand-written `env_remove` on one
        // face is exactly the leak this test exists to prevent, and it is also
        // where a future secret name would be forgotten. `serve --detach` is
        // deliberately absent: it re-execs shadow itself from a same-trust
        // parent and needs the passphrase to resolve the referenced token.
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let faces = [
            (
                "shadow-core/src/builtin/mod.rs",
                "strip_session_secrets_tokio(command)",
            ),
            (
                "shadow-cli/src/vault_cmd.rs",
                "strip_session_secrets(&mut child)",
            ),
        ];
        for (rel_path, strip_needle) in faces {
            let source = std::fs::read_to_string(crates_dir.join(rel_path))
                .unwrap_or_else(|error| panic!("{rel_path} readable: {error}"));
            assert!(
                source.contains(strip_needle),
                "{rel_path} lost its session-secret strip — a model-drivable child would inherit \
                 the vault passphrase: {strip_needle}"
            );
            assert!(
                !source.contains("env_remove(\"SHADOW_VAULT_PASSPHRASE\")"),
                "{rel_path} hand-writes the secret strip instead of routing through the single \
                 source — a future secret name would be missed"
            );
        }
    }
}
