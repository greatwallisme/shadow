//! Tests for project-level ed25519 key management.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use crate::key::{DaemonIdentity, check_key_permissions, key_path_for};

#[test]
fn test_first_run_generates_keypair() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project_dir = temp.path().join("myproject");
    fs::create_dir_all(&project_dir).expect("create project dir");

    let identity =
        DaemonIdentity::load_or_generate(&project_dir).expect("first run generates keypair");

    // Key file exists at project-level path.
    let key_path = key_path_for(&project_dir);
    assert!(key_path.exists(), "key.pem must exist after first run");

    // Permissions are 0600.
    let metadata = fs::metadata(&key_path).expect("stat key file");
    let mode = metadata.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "key.pem must have 0600 permissions");

    // ID is 32 hex chars.
    let id = identity.id();
    assert_eq!(id.len(), 32, "ID must be 32 hex chars");
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));

    // Public key is 64 hex chars.
    let pub_hex = identity.public_key_hex();
    assert_eq!(pub_hex.len(), 64);

    // Fingerprint is colon-separated pairs.
    let fp = identity.fingerprint();
    let parts: Vec<&str> = fp.split(':').collect();
    assert_eq!(
        parts.len(),
        32,
        "fingerprint must be 32 colon-separated pairs"
    );
}

#[test]
fn test_restart_preserves_id() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project_dir = temp.path().join("myproject");
    fs::create_dir_all(&project_dir).expect("create project dir");

    let identity1 = DaemonIdentity::load_or_generate(&project_dir).expect("first run");
    let id1 = identity1.id();
    let pub1 = identity1.public_key_hex();

    // Simulate restart: load again from same project directory.
    let identity2 =
        DaemonIdentity::load_or_generate(&project_dir).expect("restart loads existing key");
    let id2 = identity2.id();
    let pub2 = identity2.public_key_hex();

    assert_eq!(id1, id2, "ID must be stable across restarts");
    assert_eq!(pub1, pub2, "public key must be stable across restarts");
}

#[test]
fn test_private_key_permissions() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project_dir = temp.path().join("myproject");
    fs::create_dir_all(&project_dir).expect("create project dir");

    let key_path = key_path_for(&project_dir);
    DaemonIdentity::generate_and_save(&key_path).expect("generate key");

    // Correct permissions pass.
    check_key_permissions(&key_path).expect("0600 permissions accepted");

    // Wrong permissions fail.
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let result = check_key_permissions(&key_path);
    assert!(result.is_err(), "0644 permissions must be rejected");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("644") || err.contains("600"),
        "error message must name the offending and expected permissions: {err}"
    );
}

#[test]
fn test_corrupt_key_file_rejected() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project_dir = temp.path().join("myproject");
    fs::create_dir_all(&project_dir).expect("create project dir");

    let key_path = key_path_for(&project_dir);
    let daemon_dir = key_path.parent().expect("daemon dir");
    fs::create_dir_all(daemon_dir).expect("create daemon dir");

    // Write garbage to key.pem.
    fs::write(&key_path, b"not a valid key").expect("write garbage");
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).expect("chmod 600");

    let result = DaemonIdentity::load_or_generate(&project_dir);
    assert!(result.is_err(), "corrupt key file must be rejected");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("malformed"),
        "error must say 'malformed': {err}"
    );
}

#[test]
fn test_sign_and_verify() {
    let temp = tempfile::tempdir().expect("temp dir");
    let project_dir = temp.path().join("myproject");
    fs::create_dir_all(&project_dir).expect("create project dir");

    let identity = DaemonIdentity::load_or_generate(&project_dir).expect("generate identity");

    let message = b"register:a3f7d2b8c1e4f6a2";
    let signature = identity.sign(message);

    // Valid signature verifies.
    assert!(
        DaemonIdentity::verify(identity.public_key_bytes(), message, &signature),
        "valid signature must verify"
    );

    // Wrong message fails.
    assert!(
        !DaemonIdentity::verify(identity.public_key_bytes(), b"tampered", &signature),
        "wrong message must fail verification"
    );

    // Wrong public key fails.
    let other = DaemonIdentity::generate_and_save(&temp.path().join("other.pem"))
        .expect("generate other identity");
    assert!(
        !DaemonIdentity::verify(other.public_key_bytes(), message, &signature),
        "wrong public key must fail verification"
    );
}

#[test]
fn test_project_level_key_isolation() {
    let temp = tempfile::tempdir().expect("temp dir");

    // Project A.
    let project_a = temp.path().join("project_a");
    fs::create_dir_all(&project_a).expect("create project A");

    // Project B.
    let project_b = temp.path().join("project_b");
    fs::create_dir_all(&project_b).expect("create project B");

    let identity_a = DaemonIdentity::load_or_generate(&project_a).expect("identity A");
    let identity_b = DaemonIdentity::load_or_generate(&project_b).expect("identity B");

    // Keys are at project-level paths.
    let key_a = key_path_for(&project_a);
    let key_b = key_path_for(&project_b);
    assert!(
        key_a.starts_with(&project_a),
        "key A must be under project A"
    );
    assert!(
        key_b.starts_with(&project_b),
        "key B must be under project B"
    );

    // Different projects have different IDs and keys.
    assert_ne!(
        identity_a.id(),
        identity_b.id(),
        "different projects must have different IDs"
    );
    assert_ne!(
        identity_a.public_key_hex(),
        identity_b.public_key_hex(),
        "different projects must have different keys"
    );

    // Deleting project A's key directory does not affect project B.
    fs::remove_dir_all(project_a.join(".shadow")).expect("delete project A .shadow");
    let identity_b2 =
        DaemonIdentity::load_or_generate(&project_b).expect("identity B after A deleted");
    assert_eq!(
        identity_b.public_key_hex(),
        identity_b2.public_key_hex(),
        "project B key must survive project A deletion"
    );
}
