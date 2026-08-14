//! Build-time dead-code elimination (contract 024).
//!
//! The workspace builds `shadow-flags` with the `demo-buildtime` feature off,
//! so the marker literal must be eliminated from the compiled `shadow-flag-demo`
//! binary. `CARGO_BIN_EXE_` points at the binary cargo already built for this
//! test, with no nested cargo invocation.

use std::io::Read as _;

/// The marker literal that `#[cfg(feature = "demo-buildtime")]` would emit.
const MARKER: &str = "SHADOW_BUILD_TIME_DEMO_MARKER";

#[test]
fn test_build_time_dead_code_elimination() {
    let exe = env!("CARGO_BIN_EXE_shadow-flag-demo");
    let mut bytes = Vec::new();
    std::fs::File::open(exe)
        .expect("demo binary readable")
        .read_to_end(&mut bytes)
        .expect("demo binary read");
    assert!(
        !bytes
            .windows(MARKER.len())
            .any(|window| window == MARKER.as_bytes()),
        "the disabled build-time feature's marker literal must not appear in the artifact"
    );

    // Running the binary confirms the runtime fallback path.
    let output = std::process::Command::new(exe)
        .output()
        .expect("demo binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("marker: none"),
        "the disabled feature falls back to the empty marker, got: {stdout}"
    );
    assert!(!stdout.contains(MARKER));
}
