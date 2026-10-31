//! Tests for the relay allow-list.

use std::fs;

use crate::allow::AllowList;

#[test]
fn test_allow_list_load_and_check() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("relay.allow");

    let content = "\
# This is a comment
3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a

aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
";
    fs::write(&allow_path, content).expect("write allow-list");

    let list = AllowList::load(&allow_path).expect("load allow-list");
    assert_eq!(list.len(), 2, "two valid keys expected");
    assert!(list.is_allowed("3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a"));
    assert!(list.is_allowed("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert!(!list.is_allowed("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));
}

#[test]
fn test_allow_file_missing_refuses_start() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("nonexistent.allow");

    let result = AllowList::load(&allow_path);
    assert!(result.is_err(), "missing file must be rejected");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("cannot read"),
        "error must explain the file cannot be read: {err}"
    );
}

/// test_reload_malformed_file_keeps_old_entries_fail_closed: when a hot
/// reload encounters a malformed replacement file, the existing in-memory
/// allow-list must be preserved (fail-closed) and the error surfaced.
#[test]
fn test_reload_malformed_file_keeps_old_entries_fail_closed() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("relay.allow");

    let good = "3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a\n";
    fs::write(&allow_path, good).expect("write good");

    let mut list = AllowList::load(&allow_path).expect("load");
    assert!(list.is_allowed("3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a"));

    // Replace with a malformed file (mtime must differ).
    std::thread::sleep(std::time::Duration::from_millis(100));
    fs::write(&allow_path, "not-a-valid-key-line\n").expect("write malformed");
    std::thread::sleep(std::time::Duration::from_millis(100));

    let result = list.reload_if_changed();
    assert!(result.is_err(), "malformed reload must be an error");
    // Fail-closed: the old, still-valid entries survive.
    assert!(
        list.is_allowed("3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a"),
        "old allow-list entries must be preserved on a failed reload"
    );
}

#[test]
fn test_allow_file_malformed_rejected() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("relay.allow");

    // Write a file with a valid key followed by garbage.
    let content = "\
3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a
this is not a valid key
";
    fs::write(&allow_path, content).expect("write malformed allow-list");

    let result = AllowList::load(&allow_path);
    assert!(result.is_err(), "malformed line must be rejected");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("line 2"),
        "error must name the line number: {err}"
    );
}

#[test]
fn test_allow_list_hot_reload() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("relay.allow");

    let key_a = "3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a";
    let key_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    // Initial: only key_a.
    fs::write(&allow_path, format!("{key_a}\n")).expect("write initial");
    let mut list = AllowList::load(&allow_path).expect("load initial");
    assert!(list.is_allowed(key_a));
    assert!(!list.is_allowed(key_b));

    // No change: reload_if_changed returns false.
    let changed = list.reload_if_changed().expect("check no change");
    assert!(!changed, "no file change means no reload");

    // Modify file: add key_b.
    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(&allow_path, format!("{key_a}\n{key_b}\n")).expect("write updated");
    std::thread::sleep(std::time::Duration::from_millis(50));
    let changed = list.reload_if_changed().expect("reload after change");
    assert!(changed, "file change detected");
    assert!(list.is_allowed(key_a), "key_a still allowed");
    assert!(list.is_allowed(key_b), "key_b now allowed");

    // Remove key_a.
    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(&allow_path, format!("{key_b}\n")).expect("write without key_a");
    std::thread::sleep(std::time::Duration::from_millis(50));
    let changed = list.reload_if_changed().expect("reload after removal");
    assert!(changed, "removal detected");
    assert!(!list.is_allowed(key_a), "key_a removed");
    assert!(list.is_allowed(key_b), "key_b still allowed");
}

#[test]
fn test_empty_allow_list_denies_all() {
    let list = AllowList::empty();
    assert!(list.is_empty());
    assert!(!list.is_allowed("3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a"));
}

#[test]
fn test_allow_list_case_insensitive() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("relay.allow");

    // Uppercase hex in file.
    fs::write(
        &allow_path,
        "3F5A8C9B2D1E4F7A6C5B8D9E2F1A3B4C5D6E7F8A9B0C1D2E3F4A5B6C7D8E9F0A\n",
    )
    .expect("write uppercase");

    let list = AllowList::load(&allow_path).expect("load");
    // Lookup with lowercase must match.
    assert!(list.is_allowed("3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a"));
}

#[test]
fn test_allow_list_lookup_uppercase_key_matches() {
    let temp = tempfile::tempdir().expect("temp dir");
    let allow_path = temp.path().join("relay.allow");

    // Lowercase entry on disk.
    fs::write(
        &allow_path,
        "3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a\n",
    )
    .expect("write lowercase");

    let list = AllowList::load(&allow_path).expect("load");
    // A client presenting the same key in uppercase must still be allowed —
    // the signature was computed over the exact bytes sent, so the relay
    // cannot lowercase the key before verification and must canonicalize at
    // lookup time instead.
    assert!(
        list.is_allowed("3F5A8C9B2D1E4F7A6C5B8D9E2F1A3B4C5D6E7F8A9B0C1D2E3F4A5B6C7D8E9F0A"),
        "uppercase-hex public key must match its lowercased allow-list entry"
    );
}
