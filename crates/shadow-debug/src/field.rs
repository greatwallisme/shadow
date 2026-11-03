//! The shared field-key vocabulary.
//!
//! A report owns its own field names — that is the point of
//! [`super::report::DebugReport`]. But a few facts repeat across modules, and
//! three spellings of the same fact (`ms` / `wall_ms` / `duration_ms`) make two
//! channels uncomparable. These constants are the shared spelling for those.
//!
//! A report uses them like any other key: `.field(FIELD_DURATION_MS, elapsed)`.
//! There is no validation tying a key to a type — the value is always a string
//! on the wire, so a numeric field never needs its own variant.

/// A wall-clock duration in milliseconds.
pub const FIELD_DURATION_MS: &str = "duration_ms";

/// A byte count.
pub const FIELD_BYTES: &str = "bytes";

/// A success flag (`true` / `false`).
pub const FIELD_OK: &str = "ok";

/// A retry or dispatch attempt number, 1-based.
pub const FIELD_ATTEMPT: &str = "attempt";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shared_field_keys_are_distinct() {
        // Two constants with the same spelling would silently merge two
        // different facts into one column.
        let all = [FIELD_DURATION_MS, FIELD_BYTES, FIELD_OK, FIELD_ATTEMPT];
        let distinct: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(distinct.len(), all.len(), "every shared key is unique");
    }

    #[test]
    fn test_shared_field_keys_are_snake_case() {
        // The wire is JSON and the panel prints keys verbatim; a stray
        // uppercase would read as a different vocabulary.
        for key in [FIELD_DURATION_MS, FIELD_BYTES, FIELD_OK, FIELD_ATTEMPT] {
            assert!(
                key.chars().all(|ch| ch.is_ascii_lowercase() || ch == '_'),
                "{key} is snake_case"
            );
        }
    }
}
