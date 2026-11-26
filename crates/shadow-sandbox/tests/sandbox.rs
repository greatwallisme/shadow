//! Contract 032 scenarios: enforcement, configuration, trust overrides.

use std::path::{Path, PathBuf};

use shadow_core::toolkit::SandboxGate as _;
use shadow_sandbox::{CoreSandboxGate, Error, Mode, Sandbox, SandboxConfig};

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
            // The jail mounts the host auth database's SIBLINGS (passwd,
            // group, ...) but never the auth database itself.
            let shadow = exec_sandbox
                .run(&["cat".to_owned(), "/etc/shadow".to_owned()])
                .await
                .expect("bwrap runs the shadow probe");
            assert_ne!(
                shadow.exit_code,
                Some(0),
                "the host auth database must not be readable inside the jail"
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
async fn test_bwrap_default_system_mounts_reachable() {
    // Contract 032 revision (third-party review 2026-10-07, SB-3): the
    // bubblewrap jail mounts the host system resolve-and-exec trees
    // READ-ONLY by default — with an EMPTY readonly config the jailed tool
    // binary must still resolve and run (the sample-configured mode used to
    // produce `bwrap: execvp ls: No such file or directory` shape). The
    // discriminating face vs the pre-revision behavior: zero configured
    // readonly roots, yet `sh` executes inside the jail. The default
    // mounts are also READ-ONLY: writing through them fails.
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![],
        readonly: vec![],
        image: None,
    };
    match Sandbox::init(config).await {
        Ok(sandbox) => {
            let wrapped = sandbox.wrap_command("sh");
            // The default set precedes the argv and every entry is a
            // --ro-bind (never --bind).
            let ro_positions: Vec<usize> = wrapped
                .windows(3)
                .enumerate()
                .filter_map(|(i, w)| {
                    (w[0] == "--ro-bind"
                        && crate_system_dirs().iter().any(|d| w[1] == *d)
                        && w[2] == w[1])
                        .then_some(i)
                })
                .collect();
            assert!(
                !ro_positions.is_empty(),
                "at least one default system ro-mount is declared: {wrapped:?}"
            );
            let argv0_pos = wrapped.iter().position(|a| a == "sh").expect("tool argv");
            assert!(
                ro_positions.iter().all(|p| *p < argv0_pos),
                "the default mounts precede the tool argv: {wrapped:?}"
            );
            let probe = sandbox
                .run(&[
                    "sh".to_owned(),
                    "-c".to_owned(),
                    "echo default-mounts-ok".to_owned(),
                ])
                .await
                .expect("jailed exec with zero configured mounts");
            assert_eq!(
                probe.exit_code,
                Some(0),
                "the tool binary resolves in the jail WITHOUT configured readonly roots: {}",
                probe.output
            );
            assert!(probe.output.contains("default-mounts-ok"));
        }
        Err(Error::Init(_)) => {
            // Host without bwrap: the default-mount face cannot be
            // exercised; init failed loudly (no silent downgrade).
        }
        Err(other) => {
            assert!(matches!(other, Error::Init(_)), "unexpected init failure");
        }
    }
}

/// The host's default system trees and `/etc` runtime files (whatever
/// subset exists here) for asserting the wrap face — mirrors
/// `DEFAULT_SYSTEM_READONLY_DIRS` + `DEFAULT_SYSTEM_READONLY_FILES`
/// existence-filtered.
fn crate_system_dirs() -> Vec<String> {
    ["/usr", "/bin", "/sbin", "/lib", "/lib64"]
        .iter()
        .chain(
            [
                "/etc/ld.so.cache",
                "/etc/ld.so.conf",
                "/etc/nsswitch.conf",
                "/etc/passwd",
                "/etc/group",
                "/etc/resolv.conf",
                "/etc/localtime",
                "/etc/ssl",
            ]
            .iter(),
        )
        .filter(|d| Path::new(d).exists())
        .map(|d| (*d).to_owned())
        .collect()
}

#[tokio::test]
async fn test_core_gate_routes_through_sandbox() {
    // The core-facing adapter (what the tool layer executes through) routes
    // shell commands into the sandbox boundary and enforces path checks
    // with the same semantics as the concrete sandbox.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let gate = CoreSandboxGate::new(sandbox, shadow_core::toolkit::AdditionalDirsSlot::default());
    let outcome = gate
        .exec(
            "echo gate-ok",
            &PathBuf::from("."),
            std::time::Duration::from_secs(5),
        )
        .await
        .expect("gate exec");
    assert!(outcome.success);
    assert!(outcome.output.contains("gate-ok"));
    // local_direct imposes no path boundary.
    let unchecked = gate.check_path(&PathBuf::from("/any/path"));
    assert!(matches!(unchecked, Ok(())));
}

#[tokio::test]
async fn test_sandboxed_run_emits_one_tools_row() {
    // REQ-SHADOW-DEBUG (通道 B): the sandbox reports one row per run naming
    // the isolation mode and the wall time — the one fact a tool card cannot
    // show is which backend actually executed.
    let sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
        shadow_debug::DebugLevel::Trace,
    ));
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init")
        .with_debug_sink(std::sync::Arc::clone(&sink) as shadow_debug::SinkHandle);
    let outcome = sandbox
        .run_with_timeout(
            &["true".to_owned()],
            std::time::Duration::from_secs(5),
            &PathBuf::from("."),
        )
        .await
        .expect("runs");
    assert_eq!(outcome.exit_code, Some(0));
    let rows = sink.rows();
    assert_eq!(rows.len(), 1, "one row per run: {rows:?}");
    assert_eq!(rows[0].channel(), shadow_debug::DebugChannel::Tools);
    assert!(
        rows[0].message().contains("sandbox mode=LocalDirect"),
        "{rows:?}"
    );

    // The default (no sink installed) is inert: no panic, no row.
    let quiet = Sandbox::init(SandboxConfig::default()).await.expect("init");
    quiet
        .run_with_timeout(
            &["true".to_owned()],
            std::time::Duration::from_secs(5),
            &PathBuf::from("."),
        )
        .await
        .expect("runs");
}

#[tokio::test]
async fn test_sandbox_child_env_strips_shadow_minimal() {
    // Contract 205: the session-scoped startup switch is stripped by the
    // SAME single spawn-face strip the bash tool's direct face uses — the
    // sandbox face is where a per-face env_remove would leak (the 205
    // review F2). Verified by REAL execution: the var is set in THIS
    // (parent) process and the sandboxed child's env must not carry it.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let gate = CoreSandboxGate::new(sandbox, shadow_core::toolkit::AdditionalDirsSlot::default());
    // SAFETY: test process; matches the env-mutation discipline the
    // shadow-mcp / shadow-ssh / shadow-lua test suites already use. The
    // std unsafe contract on `set_var` excludes CONCURRENT env access —
    // under `cargo test` parallelism another thread reading the env is a
    // formal race, accepted for this narrow window (set immediately
    // before the exec, removed immediately after it).
    unsafe { std::env::set_var("SHADOW_MINIMAL", "1") };
    let outcome = gate
        .exec(
            "printf %s \"${SHADOW_MINIMAL-UNSET}\"",
            &PathBuf::from("."),
            std::time::Duration::from_secs(5),
        )
        .await
        .expect("gate exec runs");
    // SAFETY: mirror of the set above; the child has exited by now.
    unsafe { std::env::remove_var("SHADOW_MINIMAL") };
    assert!(
        outcome.success && outcome.output.contains("UNSET"),
        "the sandboxed child env must not carry SHADOW_MINIMAL: {:?}",
        outcome.output
    );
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
        // SB-5 (批4c1): the fallback mirrors the PRODUCTION containment
        // predicate — `path_within`, the same single source `check_path`
        // consults — instead of a weaker bare `starts_with`, so the
        // no-bwrap test path rejects exactly what production rejects.
        let inside = self
            .writable
            .iter()
            .any(|root| shadow_protocol::pathing::path_within(path, root));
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
    // when absent, init fails explicitly (never local fallback). The
    // writable root is a REAL directory: the SB-8 self-heal (batch 4c2)
    // skips nonexistent config roots at wrap time — same degrade face the
    // additional roots got in review F-5 — so a synthetic path would no
    // longer appear in the volume list.
    let workspace_guard = shadow_testkit::TempDir::new("shadow-sandbox-container-wrap");
    let workspace = workspace_guard.path().to_path_buf();
    let config = SandboxConfig {
        mode: Mode::Container,
        writable: vec![workspace.clone()],
        readonly: vec![],
        image: Some("alpine:3".to_owned()),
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
            let target = workspace.to_string_lossy().to_string();
            assert!(
                wrapped.iter().any(|a| a.starts_with(&format!("{target}:"))),
                "the real workspace root is mounted: {wrapped:?}"
            );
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

// 2026-10-06 批4a SB-2: the bool-form apply_no_approve unit test retired
// with the duplicate; the typed override semantics live in shadow-execpolicy
// (model tests over evaluate/apply_no_approve).

// --- Contract 032 exec-mount injection face (2026-09-24 review revision) ---
#[tokio::test]
async fn test_sandbox_exec_with_extra_mounts() {
    // local_direct: the extras are a no-op (there is no jail to extend) and
    // the command really runs.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let outcome = sandbox
        .exec_with_mounts(
            &[
                "sh".to_owned(),
                "-c".to_owned(),
                "echo mounts-ok".to_owned(),
            ],
            std::time::Duration::from_secs(5),
            &std::env::temp_dir(),
            &[PathBuf::from("/tmp/never-mounted-rw")],
            &[PathBuf::from("/etc")],
        )
        .await
        .expect("local exec with declared mounts");
    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.output.contains("mounts-ok"));

    // Bubblewrap: the per-call extras ride the jail with the SAME shapes as
    // the configured mounts, and they are REACHABLE — the extra rw target
    // accepts writes from inside, the extra ro source reads through.
    let temp = tempfile::tempdir().expect("temp workspace");
    let extra_rw = tempfile::tempdir().expect("extra rw dir");
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![temp.path().to_path_buf()],
        readonly: system_readonly_mounts(),
        image: None,
    };
    match Sandbox::init(config).await {
        Ok(sandbox) => {
            let wrapped = sandbox.wrap_command_with_mounts(
                "sh",
                &[extra_rw.path().to_path_buf()],
                &[PathBuf::from("/etc")],
            );
            let bind_pos = wrapped
                .windows(3)
                .position(|w| w[0] == "--bind" && w[1] == extra_rw.path().to_string_lossy())
                .expect("extra rw mount declared");
            let ro_pos = wrapped
                .windows(3)
                .position(|w| w[0] == "--ro-bind" && w[1] == "/etc")
                .expect("extra ro mount declared");
            let argv0_pos = wrapped.iter().position(|a| a == "sh").expect("tool argv");
            assert!(
                bind_pos < argv0_pos && ro_pos < argv0_pos,
                "the declared mounts precede the tool argv: {wrapped:?}"
            );
            let probe = sandbox
                .exec_with_mounts(
                    &[
                        "sh".to_owned(),
                        "-c".to_owned(),
                        format!(
                            "echo jail-write > {rw}/probe.md && cat /etc/hostname",
                            rw = extra_rw.path().display()
                        ),
                    ],
                    std::time::Duration::from_secs(10),
                    &std::env::temp_dir(),
                    &[extra_rw.path().to_path_buf()],
                    &[PathBuf::from("/etc")],
                )
                .await
                .expect("jailed exec with extra mounts");
            assert_eq!(
                probe.exit_code,
                Some(0),
                "both extras reachable inside the jail: {}",
                probe.output
            );
            let landed = std::fs::read_to_string(extra_rw.path().join("probe.md"))
                .expect("the jailed write landed on the host through the extra mount");
            assert!(landed.contains("jail-write"));
        }
        Err(Error::Init(_)) => {
            // Host without bwrap: init fails explicitly (contract 032) —
            // the local_direct arm above still pins the entry's shape.
        }
        Err(other) => {
            assert!(matches!(other, Error::Init(_)), "unexpected init failure");
        }
    }
}

#[tokio::test]
async fn test_sandbox_exec_without_extra_mounts_unchanged() {
    // The no-op invariant (contract 032): exec_with_mounts with empty
    // declarations produces the EXACT command face plain exec produces —
    // structurally, because wrap_command itself delegates to
    // wrap_command_with_mounts with empty lists.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    assert_eq!(
        sandbox.wrap_command("cargo"),
        sandbox.wrap_command_with_mounts("cargo", &[], &[]),
        "local_direct argv identical with no extra mounts"
    );
    let plain = sandbox
        .run(&["sh".to_owned(), "-c".to_owned(), "echo same".to_owned()])
        .await
        .expect("plain run");
    let declared = sandbox
        .exec_with_mounts(
            &["sh".to_owned(), "-c".to_owned(), "echo same".to_owned()],
            std::time::Duration::from_secs(5),
            &std::env::temp_dir(),
            &[],
            &[],
        )
        .await
        .expect("run with no extra mounts");
    assert_eq!(plain.exit_code, declared.exit_code);
    assert_eq!(plain.output, declared.output);

    // The isolated modes keep the same identity when the backend exists.
    for mode in [Mode::Bubblewrap, Mode::Container] {
        let config = SandboxConfig {
            mode,
            writable: vec![workspace()],
            readonly: vec![],
            image: Some("alpine:3".to_owned()),
        };
        match Sandbox::init(config).await {
            Ok(sandbox) => assert_eq!(
                sandbox.wrap_command("ls"),
                sandbox.wrap_command_with_mounts("ls", &[], &[]),
                "{mode:?} argv identical with no extra mounts"
            ),
            // Backend absent on this host: explicit init failure, no
            // downgrade (contract 032) — nothing to compare against.
            Err(Error::Init(_)) => {}
            Err(other) => {
                assert!(matches!(other, Error::Init(_)), "unexpected init failure");
            }
        }
    }
}

#[tokio::test]
async fn test_sandbox_extra_mount_rejects_relative_path() {
    // The absolute rule (contract 032): a relative extra mount is refused
    // BEFORE any command runs, on every mode — proven on local_direct with
    // a marker file the refused command would have created.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let marker = std::env::temp_dir().join("shadow-032-relative-mount-marker");
    let _ = std::fs::remove_file(&marker);
    let result = sandbox
        .exec_with_mounts(
            &[
                "sh".to_owned(),
                "-c".to_owned(),
                format!("touch {}", marker.display()),
            ],
            std::time::Duration::from_secs(5),
            &std::env::temp_dir(),
            &[PathBuf::from("relative/store")],
            &[],
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Boundary(msg)) if msg.contains("absolute")),
        "a relative extra mount must be an explicit boundary error, got {result:?}"
    );
    assert!(
        !marker.exists(),
        "the refused command must not have executed"
    );
    // The rule covers the read-only list with the same verdict.
    let result = sandbox
        .exec_with_mounts(
            &["sh".to_owned(), "-c".to_owned(), "echo no".to_owned()],
            std::time::Duration::from_secs(5),
            &std::env::temp_dir(),
            &[],
            &[PathBuf::from("relative/ro")],
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Boundary(msg)) if msg.contains("relative/ro")),
        "a relative ro mount is refused with the same verdict, got {result:?}"
    );
}

// --- Contract 122/127: capped child-output collection ---

#[tokio::test]
async fn test_sandbox_unbounded_output_capped_126() {
    test_sandbox_unbounded_output_capped_with_magic("9126-cap-tk").await;
}

#[tokio::test]
async fn test_sandbox_unbounded_output_capped() {
    test_sandbox_unbounded_output_capped_with_magic("122-cap-tk").await;
}

// Parameterized probe token (M1.4 discipline): the original test and its
// alias previously shared one `yes` token, so under cargo's default parallel
// run each instance's `pgrep -f` probe caught the OTHER instance's still-
// streaming child (the 500ms deadline + 200ms settle windows overlap) and
// the termination assertion flapped. Distinct tokens — non-prefix of any
// existing magic string — make each probe see only its own process tree.
async fn test_sandbox_unbounded_output_capped_with_magic(magic: &str) {
    // `yes` streams forever: `Sandbox::run` must collect through the shared
    // capped collector so the returned output is bounded DURING collection
    // (never buffering without bound), carries the truncation marker, and
    // the streaming child is dead afterwards. The cap no longer kills
    // (contract 127): the drain runs until the run deadline fires and the
    // process-group guard kills the tree (contract 126). The token keeps
    // the pgrep probe from matching any other test's `yes`.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let outcome = sandbox
        .run_with_timeout(
            &["yes".to_owned(), magic.to_owned()],
            std::time::Duration::from_millis(500),
            &std::env::temp_dir(),
        )
        .await
        .expect("run collects under cap");
    assert!(
        outcome.output.len() <= shadow_core::builtin::CHILD_OUTPUT_CAP_BYTES + 128,
        "combined output must be capped: {} bytes",
        outcome.output.len()
    );
    assert!(
        outcome
            .output
            .contains(shadow_core::builtin::CHILD_OUTPUT_TRUNCATION_MARKER),
        "truncation marker must be present"
    );
    assert_eq!(
        outcome.exit_code, None,
        "a deadline-aborted run carries no exit code"
    );
    // The streaming child was killed at the run deadline (not left running).
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let probe = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(magic)
        .output()
        .expect("pgrep runs");
    assert!(
        String::from_utf8_lossy(&probe.stdout).trim().is_empty(),
        "yes must be terminated at the run deadline"
    );
}

#[tokio::test]
async fn test_sandbox_large_output_success() {
    // A finite command that outgrows the cap (700 KiB) still completes
    // naturally: the drain runs past the cap, the run is NOT aborted, and
    // the real exit code (0) is preserved alongside the truncation marker
    // (contract 127 — truncation is not a failure).
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let outcome = sandbox
        .run_with_timeout(
            &[
                "awk".to_owned(),
                "BEGIN{for(i=0;i<100000;i++)print \"line \" i}".to_owned(),
            ],
            std::time::Duration::from_secs(10),
            &std::env::temp_dir(),
        )
        .await
        .expect("finite large output completes");
    assert_eq!(outcome.exit_code, Some(0));
    assert!(
        outcome.output.len() <= shadow_core::builtin::CHILD_OUTPUT_CAP_BYTES + 128,
        "output must be capped: {} bytes",
        outcome.output.len()
    );
    assert!(
        outcome
            .output
            .contains(shadow_core::builtin::CHILD_OUTPUT_TRUNCATION_MARKER),
        "truncation marker must be present"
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

// --- Contract 126: process-tree group kill ---

/// Group-kill invariant over an independent magic probe per binding:
/// pgrep -f is a substring match, so parallel instances must not
/// share (or prefix-collide on) a magic argument.
async fn test_sandbox_timeout_kills_process_group_with_magic(magic: &str) {
    // `sh -c magic` produces no output, so only the run deadline
    // fires — and the process-group guard must kill sh AND its `sleep`
    // grandchild together. The old direct-child-only kill orphaned the
    // grandchild for the full 1000s (contract 126).
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let result = sandbox
        .run_with_timeout(
            &["sh".to_owned(), "-c".to_owned(), magic.to_owned()],
            std::time::Duration::from_millis(500),
            &std::env::temp_dir(),
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Exec(msg)) if msg.contains("deadline")),
        "silent run past the deadline must report a timeout error, got {result:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let probe = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(magic)
        .output()
        .expect("pgrep runs");
    assert!(
        String::from_utf8_lossy(&probe.stdout).trim().is_empty(),
        "sleep and sh must both be gone after the timeout (group kill)"
    );
}

#[tokio::test]
async fn test_sandbox_timeout_kills_process_group() {
    test_sandbox_timeout_kills_process_group_with_magic("sleep 1733").await;
}

#[test]
fn test_sandbox_timeout_kills_process_group_128() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(test_sandbox_timeout_kills_process_group_with_magic(
        "sleep 9128",
    ));
}

#[tokio::test]
async fn test_sandbox_drain_timeout_kills_process_group() {
    // `yes > /dev/null` is a silent grandchild: no pipe output ever latches
    // the cap, so only the run deadline bounds the drain (contract 127) —
    // and when it fires, the group guard must kill yes AND sh (contract
    // 126). The token keeps the probe distinct from other `yes` tests.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let result = sandbox
        .run_with_timeout(
            &[
                "sh".to_owned(),
                "-c".to_owned(),
                "yes 126tk2 > /dev/null".to_owned(),
            ],
            std::time::Duration::from_millis(500),
            &std::env::temp_dir(),
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Exec(msg)) if msg.contains("deadline")),
        "silent grandchild run past the deadline must report a timeout error, got {result:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let probe = std::process::Command::new("pgrep")
        .arg("-f")
        .arg("126tk2")
        .output()
        .expect("pgrep runs");
    assert!(
        String::from_utf8_lossy(&probe.stdout).trim().is_empty(),
        "yes and sh must both be gone after the deadline (group kill)"
    );
}

#[tokio::test]
async fn test_sandbox_bwrap_tree_cleanup() {
    // Bubblewrap: the inner command inherits bwrap's process group and
    // bwrap itself carries `--die-with-parent`, so when the deadline fires
    // the inner `sleep` dies with bwrap (first mechanism) or by the group
    // kill (fallback) — never left running inside the jail (contract 126).
    let temp = tempfile::tempdir().expect("temp workspace");
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![temp.path().to_path_buf()],
        readonly: system_readonly_mounts(),
        image: None,
    };
    match Sandbox::init(config).await {
        Ok(sandbox) => {
            let result = sandbox
                .run_with_timeout(
                    &["sh".to_owned(), "-c".to_owned(), "sleep 2207".to_owned()],
                    std::time::Duration::from_millis(500),
                    &std::env::temp_dir(),
                )
                .await;
            assert!(
                matches!(&result, Err(Error::Exec(msg)) if msg.contains("deadline")),
                "deadline must fire inside the jail, got {result:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let probe = std::process::Command::new("pgrep")
                .arg("-f")
                .arg("sleep 2207")
                .output()
                .expect("pgrep runs");
            assert!(
                String::from_utf8_lossy(&probe.stdout).trim().is_empty(),
                "inner sleep must die with bwrap"
            );
        }
        Err(Error::Init(_)) => {
            // Host without bwrap: init fails explicitly (contract 032),
            // so there is no jail whose tree could be left behind.
        }
        Err(other) => {
            assert!(matches!(other, Error::Init(_)), "unexpected init failure");
        }
    }
}

#[tokio::test]
async fn test_sandbox_run_timeout_parameter() {
    // The run deadline is injectable (default `SANDBOX_RUN_TIMEOUT`): a
    // short parameter fires the timeout path without waiting out the real
    // 30s default (contract 126).
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let started = std::time::Instant::now();
    let result = sandbox
        .run_with_timeout(
            &["sleep".to_owned(), "5".to_owned()],
            std::time::Duration::from_millis(300),
            &std::env::temp_dir(),
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Exec(msg)) if msg.contains("deadline")),
        "short deadline must fire instead of waiting 5 seconds, got {result:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "run must not wait out the full sleep"
    );
}

#[tokio::test]
async fn test_sandbox_container_timeout_honest() {
    // Container mode: the container's inner tree is NOT in the runtime
    // process's group — v1 kills only the runtime child and lets the
    // container runtime manage the rest. The error must not claim the tree
    // was cleaned (contract 126 honest limitation).
    let config = SandboxConfig {
        mode: Mode::Container,
        writable: vec![workspace()],
        readonly: vec![],
        image: Some("alpine:3".to_owned()),
    };
    match Sandbox::init(config).await {
        Ok(sandbox) => {
            let result = sandbox
                .run_with_timeout(
                    &["sleep".to_owned(), "5".to_owned()],
                    std::time::Duration::from_millis(300),
                    &std::env::temp_dir(),
                )
                .await;
            let message = result
                .expect_err("deadline fires in container mode")
                .to_string();
            assert!(
                message.contains("deadline"),
                "timeout error expected, got: {message}"
            );
            assert!(
                !message.contains("cleaned") && !message.contains("tree"),
                "must not claim the container tree was cleaned: {message}"
            );
        }
        Err(Error::Init(_)) => {
            // No runtime on this host: init fails explicitly (contract 032),
            // so no container run was attempted.
        }
        Err(other) => {
            assert!(matches!(other, Error::Init(_)), "unexpected init failure");
        }
    }
}

/// Contract 126 R8 / 127 R8 reap-deadline group kill over an independent
/// magic probe per binding: the pgrep cross-check must not observe a sibling
/// instance's grandchild, so each binding owns its own magic argument.
// Both callers are `cfg(unix)`: the reap-deadline group kill is a unix
// process-group concept. Without the gate this helper was dead code on Windows.
#[cfg(unix)]
async fn sandbox_daemonize_reap_deadline_with_magic(magic: &str) {
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let started = std::time::Instant::now();
    let result = sandbox
        .run_with_timeout(
            &[
                "sh".to_owned(),
                "-c".to_owned(),
                format!("exec >&- 2>&-; {magic}"),
            ],
            std::time::Duration::from_millis(300),
            &std::env::temp_dir(),
        )
        .await;
    assert!(
        matches!(&result, Err(Error::Exec(msg)) if msg.contains("deadline")),
        "reap-past-deadline must report a timeout error, got {result:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the run must not wait out the full sleep: {:?}",
        started.elapsed()
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let probe = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(magic)
        .output()
        .expect("pgrep runs");
    assert!(
        String::from_utf8_lossy(&probe.stdout).trim().is_empty(),
        "sleep must be gone after the reap-deadline group kill"
    );
}

#[cfg(unix)]
#[test]
fn test_sandbox_daemonize_reap_deadline_127() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(sandbox_daemonize_reap_deadline_with_magic("sleep 9127"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_sandbox_daemonize_reap_deadline() {
    sandbox_daemonize_reap_deadline_with_magic("sleep 1483").await;
}

#[tokio::test]
async fn test_gate_exec_timeout_injectable() {
    // The gate routes the caller's deadline into the sandbox run (contract
    // 127 R8 gate wiring): a 300 ms injected timeout ends a `sleep 5` run
    // in well under a second — no fixed 30 s `SANDBOX_RUN_TIMEOUT` wait.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let gate = CoreSandboxGate::new(sandbox, shadow_core::toolkit::AdditionalDirsSlot::default());
    let started = std::time::Instant::now();
    let result = gate
        .exec(
            "sleep 5",
            &PathBuf::from("."),
            std::time::Duration::from_millis(300),
        )
        .await;
    assert!(
        result.is_err(),
        "the injected deadline must end the run, got {result:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the gate must honour the injected deadline: {:?}",
        started.elapsed()
    );
}

#[test]
fn test_child_output_collection_guard_127() {
    test_child_output_collection_guard();
}

#[test]
fn test_child_output_collection_guard() {
    // Family guard (contracts 122/127 R8): every production `Command::new`
    // site in core + sandbox + hooks + lua-process either collects through
    // a capped collector, spawns via the shared capped spawn face, or is a
    // status-only probe (no output collection, so no cap surface). Bare
    // `.output()` / `.wait_with_output()` direct calls on a collecting
    // face are the regression this guard rejects — the hooks face joined
    // the family in contract 127, the lua process face in 127 R8.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let faces = [
        root.join("crates/shadow-core/src/builtin/mod.rs"),
        root.join("crates/shadow-sandbox/src/lib.rs"),
        root.join("crates/shadow-hooks/src/runner.rs"),
    ];
    for path in faces {
        let path = path.display().to_string();
        let source = std::fs::read_to_string(&path).expect("reads a family face source");
        // Strip the test module: only production code is guarded. The
        // boundary is the LAST `#[cfg(test)]` (the trailing `mod tests`),
        // NOT the first — a test seam embedded in a production region
        // (core's SCRIPTED_SSH thread_local at builtin/mod.rs, a cfg(test)
        // block before `mod tests`) would otherwise truncate the scan and
        // hide `local_shell`/`BashTool::run`/the group guard behind it
        // (contract 128 R9 F3), silently undoing the guard's purpose for
        // the exact collection faces this commit reworked.
        let production = source
            .rfind("#[cfg(test)]")
            .map_or(source.as_str(), |pos| &source[..pos])
            .to_owned();
        for line in production.lines() {
            let trimmed = line.trim();
            assert!(
                !trimmed.starts_with("let output = Command::new(")
                    && !trimmed.contains(".output().await")
                    && !trimmed.contains(".wait_with_output()"),
                "{path}: bare uncapped collection face: {trimmed}"
            );
        }
    }
    // The lua process face drains std pipes (not tokio Commands), so its
    // guard shape is the bare uncapped `read_to_end` on a collected stream
    // (contract 127 R8): the capped reader is a chunked loop.
    let lua_source = std::fs::read_to_string(root.join("crates/shadow-lua/stdlib/process.rs"))
        .expect("lua process source");
    assert!(
        !lua_source.contains(".read_to_end(&mut"),
        "lua process collection must go through the capped chunked reader"
    );
    // The cap constant and the truncation marker are single-sourced in
    // `shadow-protocol` (`CHILD_OUTPUT_CAP_BYTES` / `TRUNCATION_MARKER`);
    // core, hooks and lua re-export or import them, so no textual-equality
    // guard is needed here — a face cannot drift from a value it does not
    // own (contract 127 R8 revision).
}

#[test]
fn test_family_guard_scans_local_shell() {
    // Contract 128 R9 (F3): the family guard's production boundary is the
    // LAST `#[cfg(test)]` (the trailing `mod tests`), so the SCRIPTED_SSH
    // test seam in the production region does NOT truncate the scan —
    // `local_shell`, `BashTool::run` and the process-group guard, the exact
    // collection faces this commit reworked, are all inside the guarded
    // region.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let source = std::fs::read_to_string(root.join("crates/shadow-core/src/builtin/mod.rs"))
        .expect("core tooling source");
    let last_test_seam = source.rfind("#[cfg(test)]").expect("a trailing cfg(test)");
    let ssh_seam = source
        .find("// Test seam for `SshTool`")
        .expect("the ssh seam doc comment");
    assert!(
        ssh_seam < last_test_seam,
        "the SSH test seam sits in the production region, before the test module"
    );
    let production = &source[..last_test_seam];
    for needle in [
        "async fn local_shell(",
        "impl Tool for BashTool",
        "struct ProcessGroupGuard",
    ] {
        assert!(
            production.contains(needle),
            "the family guard scan must cover {needle}"
        );
    }
}

#[tokio::test]
async fn test_sandbox_gate_honors_cwd() {
    // Contract 128 R9 (F2): the gate threads the caller's working directory
    // into the sandboxed run — a sandboxed `pwd` prints the tool context's
    // cwd, NOT the process launch cwd (the divergence from the local path,
    // which sets `.current_dir(cwd)`, that F2 closes).
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let gate = CoreSandboxGate::new(sandbox, shadow_core::toolkit::AdditionalDirsSlot::default());
    let cwd = std::env::temp_dir();
    let outcome = gate
        .exec("pwd", &cwd, std::time::Duration::from_secs(5))
        .await
        .expect("gate exec");
    assert!(outcome.success, "pwd inside the sandbox succeeds");
    // Compare canonicalized paths so a symlinked temp dir (e.g. macOS
    // `/tmp` → `/private/tmp`) does not produce a spurious mismatch.
    let expect = cwd.canonicalize().unwrap_or_else(|_| cwd.clone());
    let printed = std::path::Path::new(outcome.output.trim());
    let printed = printed
        .canonicalize()
        .unwrap_or_else(|_| printed.to_path_buf());
    assert_eq!(
        printed, expect,
        "the sandboxed command must run in the caller's cwd, got: {}",
        outcome.output
    );
}

#[tokio::test]
async fn test_sandbox_timeout_message_matches_effective_deadline() {
    // Contract 128 R9 (F6): the timeout error carries the ACTUAL cutoff the
    // collector applied (`run_timeout - reap_reserve`), not the nominal
    // `run_timeout` — the message must not claim a deadline the run never
    // reached.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let run_timeout = std::time::Duration::from_millis(300);
    let effective = run_timeout.saturating_sub(shadow_core::builtin::reap_reserve(run_timeout));
    let result = sandbox
        .run_with_timeout(
            &["sleep".to_owned(), "5".to_owned()],
            run_timeout,
            &std::env::temp_dir(),
        )
        .await;
    let Err(Error::Exec(message)) = result else {
        panic!("deadline must fire, got {result:?}");
    };
    assert!(
        message.contains(&format!("{effective:?}")),
        "the message must report the effective cutoff {effective:?}, got: {message}"
    );
}

#[test]
fn test_sandbox_guard_kills_via_libc_no_subprocess() {
    // Contract 128 R9 (F8): the sandbox guard's group kill is a direct
    // libc syscall, not a spawned `kill` subprocess — drop can run on the
    // async executor and must not block it.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let source = std::fs::read_to_string(root.join("crates/shadow-sandbox/src/lib.rs"))
        .expect("sandbox source");
    let guard = source
        .find("impl Drop for ProcessGroupGuard")
        .expect("guard drop impl exists");
    let guard_drop = &source[guard..];
    assert!(
        !guard_drop.contains("Command::new(\"kill\")"),
        "the guard must kill via libc, not a subprocess spawn"
    );
    assert!(
        guard_drop.contains("libc::kill"),
        "the guard must use a direct libc group kill"
    );
}

#[tokio::test]
async fn test_sandbox_check_path_admits_additional_root() {
    // Contract 232: the additional roots join the admission set — a path
    // under an added root passes `check_path` on an isolated gate, while a
    // path outside BOTH the boot mounts and the additional set stays a
    // boundary violation.
    let boot = tempfile::tempdir().expect("boot mount");
    let extra = tempfile::tempdir().expect("additional root");
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![boot.path().to_path_buf()],
        readonly: vec![],
        image: None,
    };
    // Init succeeds only when bwrap exists; the boundary check is
    // config-driven, so construct the scenario for both host states.
    if let Ok(sandbox) = Sandbox::init(config).await {
        let additional = shadow_core::toolkit::AdditionalDirsSlot::default();
        let gate = CoreSandboxGate::new(sandbox, additional.clone());
        assert!(
            gate.check_path(&extra.path().join("f")).is_err(),
            "before the join the additional root is outside the mounts"
        );
        let _ = additional.insert(extra.path().to_path_buf());
        assert!(
            gate.check_path(&extra.path().join("f")).is_ok(),
            "the added root admits its own paths"
        );
        assert!(
            gate.check_path(&PathBuf::from("/etc/passwd")).is_err(),
            "a path under the jail's /etc runtime files is NOT admitted: \
             the jail mounts those files read-only, but check_path only \
             admits configured/additional roots, and /etc is neither"
        );
    }
}

#[tokio::test]
async fn test_sandbox_exec_declares_additional_root_mounts() {
    // Contract 232: the additional roots ride EVERY execution as writable
    // mounts — a file seeded in an additional root is readable from inside
    // the jail without being on the boot mounts, and the caller's own
    // declared mounts are forwarded beside them (the 032 discipline).
    let boot = tempfile::tempdir().expect("boot mount");
    let extra = tempfile::tempdir().expect("additional root");
    std::fs::write(extra.path().join("note.txt"), "232").expect("seed file");
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![boot.path().to_path_buf()],
        readonly: system_readonly_mounts(),
        image: None,
    };
    if let Ok(sandbox) = Sandbox::init(config).await {
        let additional = shadow_core::toolkit::AdditionalDirsSlot::default();
        let gate = CoreSandboxGate::new(sandbox, additional.clone());
        let _ = additional.insert(extra.path().to_path_buf());
        let note = extra.path().join("note.txt");
        let outcome = gate
            .exec_with_mounts(
                &format!("cat {}", note.display()),
                boot.path(),
                std::time::Duration::from_secs(10),
                &[],
                &[],
            )
            .await
            .expect("the additional-root read executes");
        assert!(outcome.success, "exit 0: {outcome:?}");
        assert_eq!(outcome.output.trim(), "232", "the mounted file reads");
    }
}

#[tokio::test]
async fn test_sandbox_exec_rides_additional_root_mounts() {
    // SB-6 (2026-10-04 third-party review): the plain `exec` face is what
    // the production bash tool calls (`SandboxGate::exec`, no extra
    // mounts), so the contract-232 additional-root join must ride THAT
    // face too — before the fix `exec` routed to `run_with_timeout` with
    // empty mounts and the file admitted by `check_path` was unreachable
    // from the jailed process (admitted-but-unreadable split).
    let boot = tempfile::tempdir().expect("boot mount");
    let extra = tempfile::tempdir().expect("additional root");
    std::fs::write(extra.path().join("note.txt"), "sb6").expect("seed file");
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![boot.path().to_path_buf()],
        readonly: system_readonly_mounts(),
        image: None,
    };
    if let Ok(sandbox) = Sandbox::init(config).await {
        let additional = shadow_core::toolkit::AdditionalDirsSlot::default();
        let gate = CoreSandboxGate::new(sandbox, additional.clone());
        let _ = additional.insert(extra.path().to_path_buf());
        let note = extra.path().join("note.txt");
        let outcome = gate
            .exec(
                &format!("cat {}", note.display()),
                boot.path(),
                std::time::Duration::from_secs(10),
            )
            .await
            .expect("the plain-exec additional-root read executes");
        assert!(outcome.success, "exit 0: {outcome:?}");
        assert_eq!(outcome.output.trim(), "sb6", "the mounted file reads");
    }
}

#[tokio::test]
async fn test_exec_skips_additional_root_deleted_mid_session() {
    // 2026-10-03 review F-5: an additional root that disappears mid-session
    // (tmp cleaners, unmounted volumes) must degrade to "not mounted" —
    // never poison EVERY execution with a `--bind` source that no longer
    // exists. The exec stays green after the deletion; check_path keeps its
    // lexical admission (the root is gone, so no real path under it can be
    // touched anyway).
    let boot = tempfile::tempdir().expect("boot mount");
    let extra = tempfile::tempdir().expect("additional root");
    let extra_path = extra.path().to_path_buf();
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![boot.path().to_path_buf()],
        readonly: system_readonly_mounts(),
        image: None,
    };
    if let Ok(sandbox) = Sandbox::init(config).await {
        let additional = shadow_core::toolkit::AdditionalDirsSlot::default();
        let gate = CoreSandboxGate::new(sandbox, additional.clone());
        let _ = additional.insert(extra_path.clone());
        drop(extra); // The root is deleted out from under the live session.
        assert!(
            !extra_path.is_dir(),
            "test precondition: the additional root is really gone"
        );
        let outcome = gate
            .exec_with_mounts(
                "echo still-alive",
                boot.path(),
                std::time::Duration::from_secs(10),
                &[],
                &[],
            )
            .await
            .expect("the execution survives the deleted root");
        assert!(outcome.success, "exit 0: {outcome:?}");
        assert_eq!(
            outcome.output.trim(),
            "still-alive",
            "the tool domain is not taken down by the deletion"
        );
    }
}

#[tokio::test]
async fn test_wrap_command_with_mounts_self_heals_vanished_extra_root() {
    // The wrap API itself (not only the CoreSandboxGate production caller)
    // must apply the missing-root self-heal to per-call extra mounts: a
    // vanished extra root degrades to "not mounted" instead of emitting a
    // `--bind` whose source no longer exists and failing every launch.
    let boot = tempfile::tempdir().expect("boot mount");
    let gone = tempfile::tempdir().expect("extra root");
    let gone_path = gone.path().to_path_buf();
    drop(gone); // The extra root is deleted before the wrap is assembled.
    assert!(
        !gone_path.is_dir(),
        "test precondition: the extra root is really gone"
    );
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![boot.path().to_path_buf()],
        readonly: vec![],
        image: None,
    };
    let sandbox = match Sandbox::init(config).await {
        Ok(sandbox) => sandbox,
        // Host without bwrap: the shape is asserted by the local_direct and
        // config-mount tests above; init failed loudly (no silent downgrade).
        Err(Error::Init(_)) => return,
        Err(other) => panic!("unexpected init failure: {other:?}"),
    };
    let wrapped = sandbox.wrap_command_with_mounts("sh", std::slice::from_ref(&gone_path), &[]);
    // The claim is narrow: the VANISHED extra is not emitted as a bind. It is
    // NOT "every bind endpoint is a directory" — that wider form is false by
    // construction, because the standard system binds include plain files
    // (`/etc/passwd`, `/etc/ld.so.cache`) and kernel pseudo-paths (`/proc`,
    // `/dev`) whose host shape differs from the container's. The wider form
    // passed on a dev box and failed on a CI runner purely on whether
    // `/etc/ld.so.cache` happened to be a file there.
    let gone_str = gone_path.to_string_lossy().into_owned();
    let emitted_for_gone = wrapped.windows(3).any(|w| {
        (w[0] == "--bind" || w[0] == "--ro-bind") && (w[1] == gone_str || w[2] == gone_str)
    });
    assert!(
        !emitted_for_gone,
        "the vanished extra root is not bound (it degrades to \"not mounted\"): {wrapped:?}"
    );
}

#[tokio::test]
async fn test_local_direct_boundary_unchanged_by_additional_dirs() {
    // Contract 232 (the 权限域扩张 stance): LocalDirect never grows a wall —
    // the pass-through check admits everything before AND after a root
    // joins, so `/add-dir` neither restricts nor pretends to restrict.
    let sandbox = Sandbox::init(SandboxConfig {
        mode: Mode::LocalDirect,
        writable: vec![],
        readonly: vec![],
        image: None,
    })
    .await
    .expect("local direct inits");
    let additional = shadow_core::toolkit::AdditionalDirsSlot::default();
    let gate = CoreSandboxGate::new(sandbox, additional.clone());
    gate.check_path(Path::new("/etc/passwd"))
        .expect("the pass-through face admits");
    let _ = additional.insert(tempfile::tempdir().expect("root").path().to_path_buf());
    gate.check_path(Path::new("/"))
        .expect("the pass-through face admits");
}

#[tokio::test]
async fn test_config_mount_selfheal_and_container_validation() {
    // Batch 4c2 (SB-8/SB-9): config mounts share the additional roots'
    // missing-root self-heal (F-5 symmetry — a root deleted mid-session
    // degrades to "not mounted", never failing every launch), the container
    // arm validates mount absoluteness at init exactly like the bwrap arm,
    // and readonly volumes carry the SELinux relabel flag (`:ro,Z`).
    let real = tempfile::tempdir().expect("temp dir");
    let missing = real.path().join("does-not-exist");

    // bwrap shape: the existing root is bound, the missing root is skipped.
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![real.path().to_path_buf()],
        readonly: vec![missing.clone()],
        image: None,
    };
    if let Ok(sandbox) = Sandbox::init(config).await {
        let wrapped = sandbox.wrap_command("ls");
        let target = real.path().to_string_lossy().to_string();
        assert!(
            wrapped.contains(&"--bind".to_owned()) && wrapped.contains(&target),
            "the existing config root is bound: {wrapped:?}"
        );
        assert!(
            !wrapped.iter().any(|a| *a == missing.to_string_lossy()),
            "a missing config root is skipped: {wrapped:?}"
        );
    }

    // Container arm: a relative config mount is refused at init — a
    // boundary defect, not a per-call detail (032 discipline).
    let config = SandboxConfig {
        mode: Mode::Container,
        writable: vec![PathBuf::from("relative/mount")],
        readonly: vec![],
        image: Some("alpine:3".to_owned()),
    };
    match Sandbox::init(config).await {
        Ok(_) => panic!("a relative container mount must fail init"),
        Err(e) => assert!(matches!(e, Error::Init(_)), "init error, got {e:?}"),
    }

    // Container arm: readonly volumes carry the relabel flag.
    let config = SandboxConfig {
        mode: Mode::Container,
        writable: vec![real.path().to_path_buf()],
        readonly: vec![real.path().to_path_buf()],
        image: Some("alpine:3".to_owned()),
    };
    if let Ok(sandbox) = Sandbox::init(config).await {
        let wrapped = sandbox.wrap_command("ls");
        let target = real.path().to_string_lossy().to_string();
        assert!(
            wrapped
                .iter()
                .any(|a| *a == format!("{target}:{target}:ro,Z")),
            "readonly volume carries the SELinux relabel flag: {wrapped:?}"
        );
    }
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn test_local_direct_windows_posix_diagnostic() {
    // Batch 4c2 (SB-10): the sandboxed LocalDirect face mirrors core's
    // bash-tool refusal instead of surfacing a raw OS spawn error.
    let sandbox = Sandbox::init(SandboxConfig::default())
        .await
        .expect("local direct init");
    let err = sandbox
        .run(&["sh".to_owned(), "-c".to_owned(), "echo hi".to_owned()])
        .await
        .expect_err("local direct exec is refused on windows");
    assert!(
        err.to_string().contains("requires a POSIX shell"),
        "the clear diagnostic surfaces: {err}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_non_utf8_mount_path_fails_init() {
    // Batch 4c2 (third-party review SB-11): a non-UTF-8 mount path would
    // be silently rewritten into U+FFFD by the argv renderer — the jail
    // mounting a DIFFERENT path. The init gate refuses it loudly.
    use std::os::unix::ffi::OsStrExt as _;
    let root_guard = shadow_testkit::TempDir::new("shadow-sb11");
    let mut root = root_guard.path().to_path_buf();
    root.push(std::ffi::OsStr::from_bytes(b"bad-\xFF-path"));
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![root.clone()],
        readonly: vec![],
        image: None,
    };
    match Sandbox::init(config).await {
        Ok(_) => panic!("a non-UTF-8 mount path must fail init"),
        Err(e) => {
            assert!(
                e.to_string().contains("not valid UTF-8"),
                "the refusal names the cause: {e}"
            );
        }
    }
}

#[tokio::test]
async fn test_declared_root_missing_at_init_fails_loudly() {
    // Review round 2 (R3): a declared config root that does not exist at
    // init is a configuration typo — an explicit init error, never the
    // silent wrap-face filter (that self-heal is for roots vanishing
    // MID-session). Structural shapes (relative / non-UTF-8) keep their own
    // error precedence.
    let config = SandboxConfig {
        mode: Mode::Bubblewrap,
        writable: vec![std::env::temp_dir().join("shadow-sb-missing-root/x")],
        readonly: vec![],
        image: None,
    };
    let err = Sandbox::init(config).await;
    assert!(
        matches!(&err, Err(Error::Init(msg)) if msg.contains("does not exist")),
        "missing declared root is an init error: {err:?}"
    );
}
