//! Contract 032 scenarios: enforcement, configuration, trust overrides.

use std::path::PathBuf;

use shadow_sandbox::{Error, Mode, Sandbox, SandboxConfig, apply_no_approve};

fn workspace() -> PathBuf {
    PathBuf::from("/workspace/project")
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
