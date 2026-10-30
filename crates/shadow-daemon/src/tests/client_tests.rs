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
