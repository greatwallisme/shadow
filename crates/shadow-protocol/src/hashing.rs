//! FNV-1a 64-bit hashing (contract 041 single source) and the lowercase hex
//! encoding every digest and key derivation in the workspace renders through.
//!
//! Every crate that fingerprints a cache prefix or instruction set uses this
//! one implementation, so the algorithm, offset basis and prime cannot drift
//! between copies.
//!
//! The hex encoder is single-sourced for a different reason: a blob pool, a
//! public key and a daemon signature are all ADDRESSED by that string. Two
//! encoders that disagree on case, width or padding produce strings that look
//! right and address the wrong blob, and the mistake only surfaces as "the
//! file history lost its content" long after the write.

/// Lowercase hex of `bytes`, two characters per byte, no separator.
///
/// This is the canonical encoding for anything whose hex form is an identity:
/// file-history blob keys, daemon public keys and signatures, temp-file
/// random suffixes. Changing case or width here re-addresses every persisted
/// blob, so the shape is pinned by a test.
#[must_use]
pub fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing into a String cannot fail (it only allocates).
        let _unused = write!(out, "{byte:02x}");
    }
    out
}

/// Lowercase hex of `bytes`, two characters per byte, single-space separated
/// (`aa bb cc`).
///
/// The operator-facing form for showing a byte payload inline — the Lua
/// binary-return renderer is the only consumer. Separated from [`hex_lower`]
/// so the canonical encoding has exactly one spelling while the display face
/// still refuses to hand-format its own hex.
#[must_use]
pub fn hex_lower_spaced(bytes: &[u8]) -> String {
    let packed = hex_lower(bytes);
    let mut out = String::with_capacity(packed.len() + bytes.len());
    for (index, chunk) in packed.as_bytes().chunks(2).enumerate() {
        if index > 0 {
            out.push(' ');
        }
        // The chunks come from an ASCII hex string, so each is valid UTF-8.
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
    }
    out
}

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
    fn test_hex_lower_shape_is_pinned() {
        // The shape IS the identity of every persisted blob and daemon key:
        // lowercase, two chars per byte, no separator, no prefix.
        assert_eq!(super::hex_lower(&[]), "");
        assert_eq!(super::hex_lower(&[0x00, 0xff, 0x1a]), "00ff1a");
        assert_eq!(super::hex_lower(&[0xab]).len(), 2);
        assert_eq!(super::hex_lower_spaced(&[0x00, 0xff, 0x1a]), "00 ff 1a");
        assert_eq!(super::hex_lower_spaced(&[]), "");
    }

    /// The single-source property: no other crate may spell the hex encoder
    /// itself. The needle is the formatting directive (`{byte:02x}`), not a
    /// function name — a copy under any name trips it.
    ///
    /// Widened to `crates/` so `shadow-cli`, which carries the session export
    /// face, cannot grow a sixth copy either.
    #[test]
    fn test_hex_encoding_is_single_source() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for path in rust_sources_under(&root.join("crates")) {
            let source = std::fs::read_to_string(&path).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            // Code only: several comments describe the `{byte:02x}` shape
            // while explaining why the local copy went away.
            let code: String = non_test
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            let carries = code.contains("{byte:02x}");
            assert!(
                !carries || path.ends_with("shadow-protocol/src/hashing.rs"),
                "{} formats hex itself; call shadow_protocol::hashing::hex_lower \
                 (blob keys and daemon ids are addressed by the exact string)",
                path.display()
            );
        }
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
