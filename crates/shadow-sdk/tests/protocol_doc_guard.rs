//! sdk N-8 (批4c1): the three faces that document the rpc method set —
//! `docs/protocol/protocol.md`, `shadow_protocol::rpc::RPC_METHODS` (the
//! single source) and the conformance fixtures — stay in sync mechanically.
//! The doc previously drifted from the table with nothing to notice; this
//! guard turns any drift red on both sides.

use std::collections::BTreeSet;

/// The method names documented in the `## 方法` table of the protocol doc.
fn documented_methods() -> BTreeSet<String> {
    let doc = include_str!("../../../docs/protocol/protocol.md");
    let mut methods = BTreeSet::new();
    let mut in_table = false;
    for line in doc.lines() {
        if line.starts_with("## 方法") {
            in_table = true;
            continue;
        }
        if in_table && line.starts_with("## ") {
            break;
        }
        if !in_table {
            continue;
        }
        // Table rows open with `| `name` ` — the backtick-wrapped first
        // cell is the method spelling.
        let Some(row) = line.strip_prefix("| `") else {
            continue;
        };
        if let Some(name) = row.split('`').next() {
            methods.insert(name.to_owned());
        }
    }
    methods
}

/// The method names the single-source table registers.
fn rpc_method_names() -> BTreeSet<String> {
    shadow_protocol::rpc::RPC_METHODS
        .iter()
        .map(|method| method.name.to_owned())
        .collect()
}

/// The method names the conformance fixtures exercise.
fn fixture_methods() -> BTreeSet<String> {
    let mut methods = BTreeSet::new();
    for line in shadow_sdk::conformance::FIXTURES.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let case: serde_json::Value = serde_json::from_str(line).expect("fixture line parses");
        // Malformed-request cases are fixtures BY DESIGN (the parse-error
        // rejection shape); they name no method and are skipped here.
        let request = case["request"].as_str().expect("request string");
        let Ok(request) = serde_json::from_str::<serde_json::Value>(request) else {
            continue;
        };
        // The designated unknown-method rejection case ("unknown-method-
        // rejected") probes a name the table must NOT register — it is the
        // fixture proving the -32000 face, not a documentation drift.
        if case["name"].as_str() == Some("unknown-method-rejected") {
            continue;
        }
        if let Some(method) = request["method"].as_str() {
            methods.insert(method.to_owned());
        }
    }
    methods
}

#[test]
fn test_protocol_doc_matches_rpc_methods() {
    let documented = documented_methods();
    assert!(
        !documented.is_empty(),
        "the doc scan must not silently come up empty"
    );
    let registered = rpc_method_names();
    let undocumented: Vec<_> = registered.difference(&documented).collect();
    let phantom: Vec<_> = documented.difference(&registered).collect();
    assert!(
        undocumented.is_empty(),
        "methods registered in RPC_METHODS but missing from protocol.md: {undocumented:?}"
    );
    assert!(
        phantom.is_empty(),
        "methods documented in protocol.md but absent from RPC_METHODS: {phantom:?}"
    );
}

#[test]
fn test_conformance_cases_reference_known_methods() {
    let exercised = fixture_methods();
    assert!(
        !exercised.is_empty(),
        "the fixture scan must not silently come up empty"
    );
    let registered = rpc_method_names();
    let unknown: Vec<_> = exercised.difference(&registered).collect();
    assert!(
        unknown.is_empty(),
        "conformance fixtures reference methods RPC_METHODS does not register: {unknown:?}"
    );
}
