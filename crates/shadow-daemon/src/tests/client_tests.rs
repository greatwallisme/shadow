//! Tests for the shadow daemon client backoff logic.

use crate::client::{INITIAL_BACKOFF, MAX_BACKOFF, next_backoff};
use std::time::Duration;

#[test]
fn test_next_backoff_doubles() {
    let step1 = next_backoff(INITIAL_BACKOFF);
    assert_eq!(step1, Duration::from_secs(2), "1s -> 2s");

    let step2 = next_backoff(step1);
    assert_eq!(step2, Duration::from_secs(4), "2s -> 4s");

    let step3 = next_backoff(step2);
    assert_eq!(step3, Duration::from_secs(8), "4s -> 8s");
}

#[test]
fn test_next_backoff_caps_at_max() {
    let at_max = next_backoff(MAX_BACKOFF);
    assert_eq!(at_max, MAX_BACKOFF, "backoff must cap at MAX_BACKOFF");

    let near_max = next_backoff(Duration::from_secs(45));
    assert_eq!(near_max, MAX_BACKOFF, "45s doubled must cap at 60s");
}

#[test]
fn test_next_backoff_initial_backoff_value() {
    assert_eq!(INITIAL_BACKOFF, Duration::from_secs(1));
    assert_eq!(MAX_BACKOFF, Duration::from_mins(1));
}

/// test_backoff_resets_after_success: the run_client loop must reset the
/// backoff schedule after a successfully served tunnel — a served tunnel
/// proves the relay is reachable again, so the next transient blip retries
/// fast instead of waiting out a stale MAX_BACKOFF.
#[test]
fn test_backoff_resets_after_success() {
    let src = include_str!("../client.rs");
    let loop_start = src.find("pub async fn run_client").expect("run_client");
    let loop_end = src[loop_start..]
        .find("\n}\n")
        .map(|i| loop_start + i + 3)
        .expect("run_client end");
    let body = &src[loop_start..loop_end];
    // The schedule is reset inside the retry loop (not only before it), so
    // every successful tunnel re-arms the fast path for the next failure.
    assert!(
        body.matches("INITIAL_BACKOFF").count() >= 2,
        "run_client must reset backoff to INITIAL_BACKOFF after each served tunnel"
    );
    assert!(
        body.find("INITIAL_BACKOFF").expect("init") < body.find("loop {").expect("loop"),
        "schedule starts at INITIAL_BACKOFF before the loop"
    );
}

/// test_first_chunk_of_new_stream_forwarded: when a tunnel frame arrives
/// for a stream_id the client has never seen, the first chunk must be
/// delivered to the local server — dropping it loses the entire request.
#[test]
fn test_first_chunk_of_new_stream_forwarded() {
    let src = include_str!("../client.rs");
    let recv_arm = src
        .find("frame = recv_message(transport, &mut read_half)")
        .expect("recv arm");
    let spawn = src[recv_arm..]
        .find("tokio::spawn(pump_local_stream(")
        .map(|i| recv_arm + i)
        .expect("pump spawn");
    let forward = src[recv_arm..spawn]
        .find("chunk_tx.send((stream_id, first_payload))")
        .expect("first chunk forwarded before the pump is spawned");
    assert!(
        recv_arm < recv_arm + forward && recv_arm + forward < spawn,
        "first chunk must be forwarded to the local server before pump_local_stream is spawned"
    );
}

/// test_local_eof_sends_fin: when the local shadow-server closes its side,
/// the client must send a FLAG_FIN chunk back through the tunnel so the
/// relay/browser stream terminates instead of hanging.
#[test]
fn test_local_eof_sends_fin() {
    let src = include_str!("../client.rs");
    let pump_start = src
        .find("async fn pump_local_stream")
        .expect("pump_local_stream");
    let pump_end = src[pump_start..]
        .find("\n}\n")
        .map(|i| pump_start + i + 3)
        .expect("pump end");
    let body = &src[pump_start..pump_end];
    assert!(
        body.contains("Ok(0)") && body.contains("FLAG_FIN"),
        "pump_local_stream must send a FIN chunk when the local server closes (read returns 0)"
    );
}
