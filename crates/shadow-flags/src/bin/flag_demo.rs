//! Build-time demo binary for contract 024 dead-code elimination.
//!
//! When the `demo-buildtime` feature is on, the binary prints the marker
//! literal; when off, the literal is dead-code-eliminated and the integration
//! test asserts it is absent from the compiled artifact.

use std::io::Write as _;

fn main() {
    let mut stdout = std::io::stdout().lock();
    #[cfg(feature = "demo-buildtime")]
    {
        let _ = writeln!(stdout, "marker: {}", shadow_flags::BUILD_TIME_DEMO_MARKER);
    }
    #[cfg(not(feature = "demo-buildtime"))]
    {
        let _ = writeln!(stdout, "marker: none");
    }
}
