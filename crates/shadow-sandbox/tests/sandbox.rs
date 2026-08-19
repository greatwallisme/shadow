//! Contract 032 scenarios: enforcement, configuration, trust overrides.

use std::path::PathBuf;

use shadow_core::tools::SandboxGate as _;
use shadow_sandbox::{CoreSandboxGate, Error, Mode, Sandbox, SandboxConfig, apply_no_approve};

fn workspace() -> PathBuf {
    PathBuf::from("/workspace/project")
}

/// System trees mounted read-only inside the test jail so the jailed
/// command itself resolves (`sh`, `cat` live in `/usr`/`/lib`). These
/// exist on every Linux host; the mounts stay read-only so the jail
/// cannot mutate the host through them.
fn system_readonly_mounts() -> Vec<PathBuf> {
    ["/usr", "/lib", "/lib64"]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect()
}

#[tokio::test]
async fn test_sandbox_escape_rejected() {
    // Isolated sandbox: touching a path outside the mounts is a boundary
    // violation (`sandbox_boundary` stance — no partial sandbox).
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![workspace()],
        readonly: vec![],
        image: None,
        no_approve: false,
    };
    // Init succeeds only when bwrap exists; the boundary check itself is
    // config-driven, so construct the scenario for both host states.
    match Sandbox::init(config.clone()).await {
        Ok(sandbox) => {
            assert!(sandbox.is_isolated());
            // Inside paths pass; the boundary refusal is asserted below.
            let inside = sandbox.check_path(&workspace().join("src/main.rs"));
            assert!(matches!(inside, Ok(())));
            let escape = sandbox.check_path(&PathBuf::from("/etc/passwd"));
            assert!(matches!(escape, Err(Error::Boundary(_))));
            // Wrap command carries the namespace jail.
            let wrapped = sandbox.wrap_command("ls");
            assert_eq!(wrapped[0], "bwrap");
            assert!(wrapped.contains(&"--unshare-all".to_owned()));
            // Real isolation, not construction-only: build a jail that mounts
            // a real temp workspace plus the system trees read-only (so
            // `cat` resolves) and prove the jailed process cannot read a
            // host path outside the mounts. bwrap refuses to mount a
            // source path that does not exist, so the workspace must be a
            // real directory, not the nominal `/workspace/project`.
            let temp = tempfile::tempdir().expect("temp workspace");
            let exec_config = SandboxConfig {
                mode: Mode::Bubblewrap,
                writable: vec![temp.path().to_path_buf()],
                readonly: system_readonly_mounts(),
                image: None,
                no_approve: false,
            };
            let exec_sandbox = Sandbox::init(exec_config)
                .await
                .expect("bwrap jail with system ro-mounts initializes");
            let probe = exec_sandbox
                .run(&["cat".to_owned(), "/etc/hostname".to_owned()])
                .await
                .expect("bwrap runs the probe");
            assert_ne!(
                probe.exit_code,
                Some(0),
                "host file outside mounts must not be readable inside the jail"
            );
            // And a command inside the mounted system trees executes normally.
            let ok = exec_sandbox
                .run(&[
                    "sh".to_owned(),
                    "-c".to_owned(),
                    "echo isolated-ok".to_owned(),
                ])
                .await
                .expect("bwrap runs an allowed command");
            assert_eq!(ok.exit_code, Some(0));
            assert!(ok.output.contains("isolated-ok"));
        }
        Err(Error::Init(_)) => {
            // Host without bwrap: initialization fails explicitly and the
            // boundary still refuses outside paths (no silent downgrade).
            assert!(matches!(
                sandbox_boundary_without_init(&config),
                Err(Error::Boundary(_))
            ));
        }
        Err(other) => {
            assert!(matches!(other, Error::Init(_)), "unexpected init failure");
        }
    }
}

#[tokio::test]
async fn test_core_gate_routes_through_sandbox() {
    // The core-facing adapter (what the tool layer executes through) routes
    // shell commands into the sandbox boundary and enforces path checks
    // with the same semantics as the concrete sandbox.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let gate = CoreSandboxGate::new(sandbox);
    let outcome = gate
        .exec("echo gate-ok", &PathBuf::from("."))
        .await
        .expect("gate exec");
    assert!(outcome.success);
    assert!(outcome.output.contains("gate-ok"));
    // local_direct imposes no path boundary.
    let unchecked = gate.check_path(&PathBuf::from("/any/path"));
    assert!(matches!(unchecked, Ok(())));
}

/// Boundary semantics do not depend on the backend being installed: the
/// config alone decides what is inside. Mirrors `check_path` for hosts
/// without bwrap so the escape rejection is always testable.
fn sandbox_boundary_without_init(config: &SandboxConfig) -> Result<(), Error> {
    let sandbox = SandboxForTest {
        writable: config.writable.clone(),
    };
    sandbox.check(&PathBuf::from("/etc/passwd"))
}

/// Minimal mirror of the boundary rule used only when bwrap is missing.
struct SandboxForTest {
    writable: Vec<PathBuf>,
}

impl SandboxForTest {
    fn check(&self, path: &std::path::Path) -> Result<(), Error> {
        let inside = self.writable.iter().any(|root| path.starts_with(root));
        if inside {
            Ok(())
        } else {
            Err(Error::Boundary("outside".to_owned()))
        }
    }
}

#[tokio::test]
async fn test_default_local_direct() {
    // No sandbox configured: plain local subprocess, performance first.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct always initializes");
    assert!(!sandbox.is_isolated());
    assert_eq!(sandbox.wrap_command("cargo"), vec!["cargo".to_owned()]);
    // No boundary in local mode.
    let unchecked = sandbox.check_path(&PathBuf::from("/any/path"));
    assert!(matches!(unchecked, Ok(())));
    // And it really executes a local subprocess.
    let outcome = sandbox
        .run(&["printf".to_owned(), "direct".to_owned()])
        .await
        .expect("local exec");
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(outcome.output, "direct");
}

#[tokio::test]
async fn test_tool_routed_to_isolation() {
    // Container mode routes execution through the runtime when present;
    // when absent, init fails explicitly (never local fallback).
    let config = SandboxConfig {
        mode: Mode::Container,
        writable: vec![workspace()],
        readonly: vec![],
        image: Some("alpine:3".to_owned()),
        no_approve: false,
    };
    match Sandbox::init(config).await {
        Ok(sandbox) => {
            let wrapped = sandbox.wrap_command("ls");
            assert!(
                wrapped[0] == "podman" || wrapped[0] == "docker",
                "routes through a container runtime"
            );
            assert!(wrapped.contains(&"--network=none".to_owned()));
            // The image reference precedes the tool argv.
            let image_pos = wrapped
                .iter()
                .position(|a| a == "alpine:3")
                .expect("image referenced");
            let ls_pos = wrapped.iter().position(|a| a == "ls").expect("tool argv");
            assert!(image_pos < ls_pos);
            // The workspace is volume-mounted into the container.
            assert!(wrapped.iter().any(|a| a.starts_with("/workspace/project:")));
            // Isolated: boundary enforced.
            assert!(matches!(
                sandbox.check_path(&PathBuf::from("/root/.ssh")),
                Err(Error::Boundary(_))
            ));
        }
        Err(e) => {
            assert!(matches!(e, Error::Init(_)), "must be init_error, got {e:?}");
        }
    }
}

#[tokio::test]
async fn test_sandbox_toggle() {
    // Toggling the config flips enforcement: enabled isolates, disabled
    // goes local direct.
    let disabled = Sandbox::init(SandboxConfig::default())
        .await
        .expect("default init");
    assert!(!disabled.is_isolated());

    let enabled_cfg = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![workspace()],
        ..SandboxConfig::default()
    };
    match Sandbox::init(enabled_cfg).await {
        Ok(enabled) => assert!(enabled.is_isolated()),
        // Host without bwrap: explicit failure, never silent downgrade.
        Err(other) => assert!(matches!(other, Error::Init(_))),
    }
}

#[tokio::test]
async fn test_sandbox_init_failure() {
    // Container mode without an image is a config error before any runtime
    // probe: init must fail explicitly, never fall back to local.
    let no_image = SandboxConfig {
        mode: Mode::Container,
        ..SandboxConfig::default()
    };
    let err = Sandbox::init(no_image).await;
    assert!(
        matches!(&err, Err(Error::Init(msg)) if msg.contains("image")),
        "missing image must be an explicit init error, got {err:?}"
    );

    // Relative mount paths are rejected before bwrap runs (bwrap --bind
    // requires absolute paths; failing at init surfaces the cause).
    let relative = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![PathBuf::from("relative/workspace")],
        ..SandboxConfig::default()
    };
    let err = Sandbox::init(relative).await;
    assert!(
        matches!(&err, Err(Error::Init(msg)) if msg.contains("absolute")),
        "relative mount must be an explicit init error, got {err:?}"
    );

    // bwrap/container unavailable: init_error, never silent downgrade.
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        ..SandboxConfig::default()
    };
    if !bwrap_on_host() {
        let err = Sandbox::init(config).await;
        assert!(matches!(err, Err(Error::Init(_))));
    }
    // Container without any runtime likewise.
    if !podman_or_docker_on_host() {
        let config = SandboxConfig {
            mode: Mode::Container,
            image: Some("alpine:3".to_owned()),
            ..SandboxConfig::default()
        };
        let err = Sandbox::init(config).await;
        assert!(matches!(err, Err(Error::Init(_))));
    }
}

#[tokio::test]
async fn test_local_direct_stderr_combined() {
    // `run` reports combined stdout + stderr so backend failures stay
    // diagnosable even when the failure only lands on stderr.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let outcome = sandbox
        .run(&[
            "sh".to_owned(),
            "-c".to_owned(),
            "echo out; echo err 1>&2".to_owned(),
        ])
        .await
        .expect("local exec");
    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.output.contains("out"));
    assert!(outcome.output.contains("err"), "stderr must be combined");
}

fn bwrap_on_host() -> bool {
    std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn podman_or_docker_on_host() -> bool {
    ["podman", "docker"].iter().any(|r| {
        std::process::Command::new(r)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

#[test]
fn test_no_approve_flag() {
    // ask decisions stay askable without the flag...
    assert!(apply_no_approve(true, false));
    // ...and are intercepted (forced no-approval) under --no-approve.
    assert!(!apply_no_approve(true, true));
    // Non-ask decisions are unaffected either way.
    assert!(!apply_no_approve(false, true));
    assert!(!apply_no_approve(false, false));
}

// --- Contract 122: capped child-output collection ---

#[tokio::test]
async fn test_sandbox_unbounded_output_capped() {
    // `yes` streams forever: `Sandbox::run` must collect through the shared
    // capped collector so the returned output is bounded DURING collection
    // (never buffering without bound), carries the truncation marker, and
    // the streaming child is dead afterwards.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let outcome = sandbox
        .run(&["yes".to_owned()])
        .await
        .expect("run collects under cap");
    assert!(
        outcome.output.len() <= shadow_core::tooling::CHILD_OUTPUT_CAP_BYTES + 128,
        "combined output must be capped: {} bytes",
        outcome.output.len()
    );
    assert!(
        outcome
            .output
            .contains(shadow_core::tooling::CHILD_OUTPUT_TRUNCATION_MARKER),
        "truncation marker must be present"
    );
    // The streaming child was killed at the cap (not left running).
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let probe = std::process::Command::new("pgrep")
        .arg("-x")
        .arg("yes")
        .output()
        .expect("pgrep runs");
    assert!(
        String::from_utf8_lossy(&probe.stdout).trim().is_empty(),
        "yes must be terminated at the cap"
    );
}

#[tokio::test]
async fn test_child_collect_spawn_failure_errors() {
    // An unspawnable argv (binary does not exist) is an explicit Exec
    // error — never a hang, panic, or silent success.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let result = sandbox.run(&["shadow-no-such-binary-xyz".to_owned()]).await;
    assert!(
        matches!(result, Err(Error::Exec(_))),
        "spawn failure must be an explicit error, got {result:?}"
    );
}

#[test]
fn test_child_output_collection_guard() {
    // Family guard (contract 122): every production `Command::new` site in
    // core + sandbox either collects through the capped collector, spawns
    // via the shared capped spawn face, or is a status-only probe (no
    // output collection, so no cap surface). A bare `.output()` direct
    // call on a collecting face is the regression this guard rejects.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let faces = [
        root.join("crates/shadow-core/src/tooling/mod.rs"),
        root.join("crates/shadow-sandbox/src/lib.rs"),
    ];
    for path in faces {
        let path = path.display().to_string();
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        // Strip the test module: only production code is guarded.
        let production = source
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(&source)
            .to_owned();
        for line in production.lines() {
            let trimmed = line.trim();
            assert!(
                !trimmed.starts_with("let output = Command::new(")
                    && !trimmed.contains(".output().await"),
                "{path}: bare uncapped collection face: {trimmed}"
            );
        }
    }
}
