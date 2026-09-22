//! FNV-1a 64-bit hashing (contract 041 single source).
//!
//! Every crate that fingerprints a cache prefix or instruction set uses this
//! one implementation, so the algorithm, offset basis and prime cannot drift
//! between copies.

/// FNV-1a 64-bit hash over `bytes`.
///
/// The offset basis and prime are the standard FNV-1a constants. The output is
/// part of the byte-stability contract: persisted fingerprints and Lua user
/// scripts depend on these exact values, so the algorithm must not change.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::fnv1a;

    #[test]
    fn test_fnv1a_output_unchanged() {
        // The output is part of the byte-stability contract (contract 041):
        // persisted fingerprints and Lua user scripts depend on these exact
        // values, so the implementation must not change.
        assert_eq!(fnv1a(b"shadow-prefix"), 0xa660_47b3_e414_9700);
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), fnv1a(b"a"));
        assert_ne!(fnv1a(b"a"), fnv1a(b"b"));
    }

    #[test]
    fn test_fnv1a_single_source() {
        // The FNV-1a implementation lives in exactly one place — this crate
        // (contract 041). The needle is the ALGORITHM CONSTANT, not a
        // function name: a copy under any other name (`fingerprint`, ...)
        // trips the same way, and the scan is workspace-wide so no file list
        // needs maintaining (the 2026-09-22 review fix — the old four-file
        // list + `fn fnv1a` needle missed shadow-config's copy). Only this
        // file's non-test source may carry the constants.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for path in rust_sources_under(&root.join("crates")) {
            let source = std::fs::read_to_string(&path).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            let carries = non_test.contains("0xcbf2_9ce4_8422_2325")
                || non_test.contains("0x0000_0100_0000_01b3");
            assert!(
                !carries || path.ends_with("shadow-protocol/src/hashing.rs"),
                "{} carries its own FNV-1a constants; call shadow_protocol::fnv1a",
                path.display()
            );
        }
    }

    /// Collects every `.rs` file under `dir`, recursively.
    fn rust_sources_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let entries = std::fs::read_dir(dir).expect("dir readable");
        for entry in entries {
            let path = entry.expect("entry readable").path();
            if path.is_dir() {
                out.extend(rust_sources_under(&path));
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
        out
    }
}
