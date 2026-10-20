//! Toolchain-drift guard.
//!
//! `rust-toolchain.toml` pins the compiler so a moving `stable` cannot turn
//! new clippy lints into failures on unchanged code (the drift that produced
//! 100+ warnings from the `assert_is_empty` family). The pin must agree with
//! the MSRV declared in `Cargo.toml`; a mismatch means one of the two was
//! bumped without the other, and the next `cargo clippy` becomes
//! machine-dependent again.

use std::path::Path;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn test_toolchain_pin_matches_msrv() {
    let root = workspace_root();
    let toolchain = std::fs::read_to_string(root.join("rust-toolchain.toml"))
        .expect("rust-toolchain.toml exists at the workspace root");
    let channel = toolchain
        .lines()
        .find_map(|line| line.trim().strip_prefix("channel"))
        .and_then(|rest| rest.split('"').nth(1))
        .expect("rust-toolchain.toml declares a channel");

    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("Cargo.toml readable");
    let msrv = manifest
        .lines()
        .find_map(|line| line.trim().strip_prefix("rust-version"))
        .and_then(|rest| rest.split('"').nth(1))
        .expect("Cargo.toml declares rust-version");

    // `rust-version = "1.96"` means 1.96.0; the channel spells the patch
    // level out. Compare the major/minor pair so the pin tracks the MSRV
    // without demanding a cosmetic rewrite on every rust-version edit.
    let minor =
        |version: &str| -> String { version.split('.').take(2).collect::<Vec<_>>().join(".") };
    assert_eq!(
        minor(channel),
        minor(msrv),
        "rust-toolchain.toml channel ({channel}) and Cargo.toml rust-version \
         ({msrv}) must name the same major.minor"
    );
    assert!(
        toolchain.contains("clippy"),
        "the pinned toolchain must carry the clippy component"
    );
    assert!(
        toolchain.contains("rustfmt"),
        "the pinned toolchain must carry the rustfmt component"
    );
}

#[test]
fn test_clippy_config_carries_no_lint_levels() {
    // Cargo owns lint LEVELS; a `[lints]` table in clippy.toml is silently
    // ignored, which is exactly the kind of quiet no-op this guard exists to
    // prevent. Only configuration keys belong in the file.
    let config = std::fs::read_to_string(workspace_root().join("clippy.toml"))
        .expect("clippy.toml exists at the workspace root");
    assert!(
        config.contains("msrv"),
        "clippy.toml pins the MSRV so version-gated suggestions stay stable"
    );
    assert!(
        !config.contains("[lints"),
        "lint levels belong in Cargo.toml [workspace.lints.*], not clippy.toml"
    );
}

#[test]
fn test_ci_pins_the_toolchain() {
    let workflow = std::fs::read_to_string(workspace_root().join(".github/workflows/spec.yml"))
        .expect("the spec workflow exists");
    assert!(
        !workflow.contains("dtolnay/rust-toolchain@stable"),
        "CI must not track `stable` — the repo pins its toolchain"
    );
    assert!(
        workflow.contains("toolchain: \"1.96.0\""),
        "CI must install the version rust-toolchain.toml pins"
    );
}
