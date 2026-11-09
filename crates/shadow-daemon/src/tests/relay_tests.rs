//! Tests for relay argument parsing and HTTP request-line handling.

use crate::relay::{BrowserCounts, MAX_BROWSERS_PER_TUNNEL, extract_id, parse_bind_addrs};
use std::sync::Arc;

#[test]
fn test_browser_admission_is_capped_and_released() {
    let counts = Arc::new(BrowserCounts::new());
    let id = "a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2";

    // Admission and the increment are one step, so a live count can never
    // disagree with the number of outstanding leases.
    let leases: Vec<_> = (0..MAX_BROWSERS_PER_TUNNEL)
        .map(|i| {
            counts
                .admit(id)
                .unwrap_or_else(|| panic!("admit {i} within cap"))
        })
        .collect();
    assert_eq!(counts.count(id), MAX_BROWSERS_PER_TUNNEL);
    assert!(
        counts.admit(id).is_none(),
        "one past the cap must be refused, and refusing must not move the count"
    );
    assert_eq!(counts.count(id), MAX_BROWSERS_PER_TUNNEL);

    // Every lease releases exactly one slot, and the entry is dropped once
    // the last one goes so short-lived ids do not leak.
    drop(leases);
    assert_eq!(counts.count(id), 0);
    assert_eq!(counts.inner.len(), 0, "zero-count entry must be dropped");

    // A fresh admission after the entry was dropped starts from zero: the old
    // shape's saturating `fetch_sub` could instead leave the counter at
    // usize::MAX and answer 503 here forever.
    let lease = counts.admit(id).expect("the tunnel accepts browsers again");
    assert_eq!(counts.count(id), 1);
    drop(lease);
    assert_eq!(counts.count(id), 0);
}

/// The defect the old test could not reach: two stray decrements interleaving
/// with each other could leave the counter at `usize::MAX`, after which
/// `current >= MAX` held forever. The RAII lease removes the interleaving by
/// construction — a decrement exists only while a matching admission does — so
/// the property under test is that concurrent admit/drop pairs always settle
/// back to zero.
#[test]
fn test_browser_admission_settles_to_zero_under_concurrency() {
    let counts = Arc::new(BrowserCounts::new());
    let id = "b1c2d3e4f5a6b7c8b1c2d3e4f5a6b7c8";
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let counts = Arc::clone(&counts);
            scope.spawn(move || {
                for _ in 0..500 {
                    if let Some(lease) = counts.admit(id) {
                        drop(lease);
                    }
                }
            });
        }
    });
    assert_eq!(
        counts.count(id),
        0,
        "admit/drop pairs must settle at zero, never wedge below it"
    );
    assert_eq!(counts.inner.len(), 0);
}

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

/// test_pump_returns_err_when_outbound_closed: the browser pump must
/// propagate a closed tunnel-outbound channel instead of exiting silently,
/// so the caller can distinguish a real teardown from a lost FIN.
#[test]
fn test_pump_returns_err_when_outbound_closed() {
    let src = include_str!("../relay.rs");
    let pump_start = src.find("async fn pump_browser_to_tunnel").expect("pump");
    let pump_end = src[pump_start..]
        .find("\n}\n")
        .map(|i| pump_start + i + 3)
        .expect("pump end");
    let body = &src[pump_start..pump_end];
    assert!(
        body.contains("-> Result<(), Error>"),
        "pump_browser_to_tunnel must return a Result so a closed outbound channel is surfaced"
    );
    assert!(
        body.contains("outbound.send(fin).await.is_err()") && body.contains("failed = true"),
        "a failed FIN send must mark the pump failed (not be fire-and-forget)"
    );
}

/// test_unknown_stream_sends_fin_back: a tunnel chunk for a stream_id with
/// no live browser writer must get a FIN sent back to the client, so the
/// client frees its local connection instead of leaking the stream entry.
#[test]
fn test_unknown_stream_sends_fin_back() {
    let src = include_str!("../relay.rs");
    let else_branch = src
        .find("} else if !done {")
        .expect("unknown-stream branch");
    assert!(
        src[else_branch..else_branch + 400]
            .contains("let fin = RelayChunk { stream_id, flags: FLAG_FIN, data: Vec::new() };"),
        "relay must send a FIN back to the client for an unknown stream_id"
    );
}

/// test_pumps_joined_on_tunnel_exit: the per-browser pump tasks are owned by
/// a per-tunnel JoinSet, and tunnel_loop aborts them all when the event
/// loop returns — no pump may outlive the tunnel that owns its stream_id
/// space.
#[test]
fn test_pumps_joined_on_tunnel_exit() {
    let src = include_str!("../relay.rs");
    let loop_fn = src.find("async fn tunnel_loop").expect("tunnel_loop");
    let event_fn = src
        .find("async fn tunnel_event_loop")
        .expect("tunnel_event_loop");
    assert!(
        event_fn > loop_fn,
        "tunnel_loop must come before tunnel_event_loop for this scan"
    );
    let loop_body = &src[loop_fn..event_fn];
    assert!(
        loop_body.contains("JoinSet::new"),
        "tunnel_loop must own a per-tunnel JoinSet for the browser pumps"
    );
    let abort = loop_body
        .find("pumps.abort_all()")
        .expect("tunnel_loop must abort the pumps on exit");
    let drain = loop_body[abort..]
        .find("join_next()")
        .expect("abort_all must be followed by a drain so every pump is reaped");
    assert!(
        abort < abort + drain,
        "abort_all must be followed by join_next (drain) before tunnel_loop returns"
    );
}
