//! Tests for the tunnel routing table.

use crate::tunnel::{MAX_BROWSERS_PER_TUNNEL, MAX_TUNNELS, RoutingTable, TunnelHandle};
use tokio::sync::mpsc;

fn make_handle(id: &str) -> TunnelHandle {
    let (tx, _rx) = mpsc::channel(1);
    TunnelHandle {
        id: id.to_owned(),
        browser_tx: tx,
        client_addr: "127.0.0.1:12345".parse().expect("addr"),
    }
}

#[test]
fn test_register_and_lookup() {
    let table = RoutingTable::new();
    let handle = make_handle("a3f7d2b8c1e4f6a2");
    table
        .register("a3f7d2b8c1e4f6a2".to_owned(), handle.clone())
        .expect("register");

    let found = table.lookup("a3f7d2b8c1e4f6a2");
    assert!(found.is_some(), "registered ID must be found");
    assert_eq!(found.expect("found").id, "a3f7d2b8c1e4f6a2");

    assert!(table.lookup("unknown").is_none());
    assert_eq!(table.len(), 1);
}

#[test]
fn test_duplicate_id_rejected() {
    let table = RoutingTable::new();
    let handle1 = make_handle("a3f7d2b8c1e4f6a2");
    let handle2 = make_handle("a3f7d2b8c1e4f6a2");

    table
        .register("a3f7d2b8c1e4f6a2".to_owned(), handle1)
        .expect("first register");
    let result = table.register("a3f7d2b8c1e4f6a2".to_owned(), handle2);
    assert!(result.is_err(), "duplicate ID must be rejected");
    assert!(
        result.unwrap_err().to_string().contains("duplicate"),
        "error must say 'duplicate'"
    );

    // Original entry is unchanged.
    assert_eq!(table.len(), 1);
    let found = table.lookup("a3f7d2b8c1e4f6a2");
    assert!(found.is_some());
}

#[test]
fn test_unregister() {
    let table = RoutingTable::new();
    let handle = make_handle("a3f7d2b8c1e4f6a2");
    table
        .register("a3f7d2b8c1e4f6a2".to_owned(), handle)
        .expect("register");
    assert_eq!(table.len(), 1);

    table.unregister("a3f7d2b8c1e4f6a2");
    assert_eq!(table.len(), 0);
    assert!(table.lookup("a3f7d2b8c1e4f6a2").is_none());

    // Unregistering unknown ID is a no-op.
    table.unregister("unknown");
}

#[test]
fn test_max_tunnels_enforced() {
    let table = RoutingTable::new();

    // Register MAX_TUNNELS tunnels.
    for i in 0..MAX_TUNNELS {
        let id = format!("{i:032x}");
        let handle = make_handle(&id);
        table.register(id, handle).expect("register up to max");
    }
    assert_eq!(table.len(), MAX_TUNNELS);

    // Next registration is rejected.
    let handle = make_handle("ffffffffffffffffffffffffffffffff");
    let result = table.register("ffffffffffffffffffffffffffffffff".to_owned(), handle);
    assert!(result.is_err(), "exceeding max tunnels must be rejected");
    assert!(
        result.unwrap_err().to_string().contains("maximum"),
        "error must say 'maximum'"
    );
}

#[test]
fn test_multiple_clients_register() {
    let table = RoutingTable::new();

    // Register 3 tunnels.
    for i in 0..3 {
        let id = format!("{i:032x}");
        let handle = make_handle(&id);
        table.register(id, handle).expect("register");
    }
    assert_eq!(table.len(), 3);

    // Each ID is independently retrievable.
    for i in 0..3 {
        let id = format!("{i:032x}");
        assert!(
            table.lookup(&id).is_some(),
            "tunnel {i} must be retrievable"
        );
    }

    // Unregister one; others survive.
    table.unregister("00000000000000000000000000000000");
    assert_eq!(table.len(), 2);
    assert!(table.lookup("00000000000000000000000000000000").is_none());
    assert!(table.lookup("00000000000000000000000000000001").is_some());
    assert!(table.lookup("00000000000000000000000000000002").is_some());
}

#[test]
fn test_is_empty() {
    let table = RoutingTable::new();
    assert!(table.is_empty());

    let handle = make_handle("a3f7d2b8c1e4f6a2");
    table
        .register("a3f7d2b8c1e4f6a2".to_owned(), handle)
        .expect("register");
    assert!(!table.is_empty());
}

#[test]
fn test_max_browsers_per_tunnel_constant() {
    // The constant must be a positive, reasonable number.
    let val = MAX_BROWSERS_PER_TUNNEL;
    assert!(
        val > 0 && val <= 100,
        "MAX_BROWSERS_PER_TUNNEL={val} out of range"
    );
}
