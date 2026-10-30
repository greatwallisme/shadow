//! Tests for relay argument parsing and HTTP request-line handling.

use crate::relay::{extract_id, parse_bind_addrs};

#[test]
fn test_parse_bind_addrs_two() {
    let (tunnel, web) = parse_bind_addrs("0.0.0.0:7000,0.0.0.0:8080").expect("two addresses parse");
    assert_eq!(tunnel, "0.0.0.0:7000");
    assert_eq!(web, "0.0.0.0:8080");
}

#[test]
fn test_bind_requires_exactly_two_ports() {
    let one = parse_bind_addrs("0.0.0.0:7000");
    assert!(one.is_err(), "one address must be rejected");
    let err = one.unwrap_err().to_string();
    assert!(
        err.contains("exactly two"),
        "error must say 'exactly two': {err}"
    );

    let three = parse_bind_addrs("0.0.0.0:7000,0.0.0.0:8080,0.0.0.0:9000");
    assert!(three.is_err(), "three addresses must be rejected");

    let zero = parse_bind_addrs("");
    assert!(zero.is_err(), "zero addresses must be rejected");
}

#[test]
fn test_extract_id_basic() {
    let (id, rest) =
        extract_id("/a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2/index.html").expect("ID extracted");
    assert_eq!(id, "a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2");
    assert_eq!(rest, "/index.html");
}

#[test]
fn test_extract_id_root_only() {
    let (id, rest) = extract_id("/a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2").expect("ID extracted");
    assert_eq!(id, "a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2");
    assert_eq!(rest, "");
}

#[test]
fn test_extract_id_with_query() {
    let (id, rest) =
        extract_id("/a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2/ws?token=abc").expect("ID extracted");
    assert_eq!(id, "a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2");
    assert_eq!(rest, "/ws");
}

#[test]
fn test_extract_id_case_normalized() {
    let (id, _rest) = extract_id("/A3F7D2B8C1E4F6A2A3F7D2B8C1E4F6A2/x").expect("ID extracted");
    assert_eq!(
        id, "a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2",
        "ID must be lowercased"
    );
}

#[test]
fn test_extract_id_rejects_unknown_id() {
    assert!(extract_id("/deadbeef/x").is_none(), "short ID rejected");
    assert!(
        extract_id("/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz/x").is_none(),
        "non-hex rejected"
    );
    assert!(extract_id("/").is_none(), "empty path rejected");
    assert!(extract_id("").is_none(), "empty string rejected");
}
