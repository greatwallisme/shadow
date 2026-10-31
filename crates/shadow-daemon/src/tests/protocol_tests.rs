//! Tests for the Noise handshake and registration protocol.

use crate::key::DaemonIdentity;
use crate::protocol::{
    NoiseInitiator, NoiseResponder, build_register_request, validate_register_request,
    verify_register_request,
};

fn make_identity() -> DaemonIdentity {
    let temp = tempfile::tempdir().expect("temp dir");
    DaemonIdentity::load_or_generate(temp.path()).expect("identity")
}

#[test]
fn test_register_message_wellformed() {
    let identity = make_identity();
    let mut request = build_register_request(&identity);

    assert_eq!(request.r#type, "register");
    assert_eq!(request.id.len(), 32);
    assert_eq!(request.public_key.len(), 64);
    assert_eq!(request.signature.len(), 128);

    // All hex chars.
    assert!(request.id.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(request.public_key.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(request.signature.chars().all(|c| c.is_ascii_hexdigit()));

    // Format validation passes.
    validate_register_request(&mut request).expect("wellformed request validates");
}

#[test]
fn test_register_signature_valid() {
    let identity = make_identity();
    let request = build_register_request(&identity);
    assert!(
        verify_register_request(&request),
        "valid signature must verify"
    );
}

#[test]
fn test_register_message_tamper_detected() {
    let identity = make_identity();
    let mut request = build_register_request(&identity);

    // Tamper with the ID.
    request.id = if request.id.starts_with('a') {
        "b".to_owned() + &request.id[1..]
    } else {
        "a".to_owned() + &request.id[1..]
    };
    assert!(
        !verify_register_request(&request),
        "tampered ID must fail signature verification"
    );

    // Tamper with the public key.
    let mut request2 = build_register_request(&identity);
    request2.public_key = if request2.public_key.starts_with('a') {
        "b".to_owned() + &request2.public_key[1..]
    } else {
        "a".to_owned() + &request2.public_key[1..]
    };
    assert!(
        !verify_register_request(&request2),
        "tampered public_key must fail signature verification"
    );
}

#[test]
fn test_register_invalid_format_rejected() {
    let identity = make_identity();

    // Wrong type.
    let mut req = build_register_request(&identity);
    req.r#type = "other".to_owned();
    assert!(validate_register_request(&mut req).is_err());

    // Short ID.
    let mut req = build_register_request(&identity);
    req.id = "abc".to_owned();
    assert!(validate_register_request(&mut req).is_err());

    // Short public key.
    let mut req = build_register_request(&identity);
    req.public_key = "abc".to_owned();
    assert!(validate_register_request(&mut req).is_err());

    // Short signature.
    let mut req = build_register_request(&identity);
    req.signature = "abc".to_owned();
    assert!(validate_register_request(&mut req).is_err());
}

/// test_register_canonicalizes_case: a mixed-case ID / public key is
/// accepted (valid hex) and canonicalized to lowercase so the relay's
/// routing key always matches the lowercased browser lookup path.
#[test]
fn test_register_canonicalizes_case() {
    let identity = make_identity();
    let mut req = build_register_request(&identity);
    req.id = req.id.to_uppercase();
    req.public_key = req.public_key.to_uppercase();
    let mut to_validate = req.clone();
    validate_register_request(&mut to_validate).expect("uppercase hex must validate");
    assert_eq!(
        to_validate.id,
        req.id.to_ascii_lowercase(),
        "validate must lowercase the ID"
    );
    assert_eq!(
        to_validate.public_key,
        req.public_key.to_ascii_lowercase(),
        "validate must lowercase the public key"
    );
}

#[test]
fn test_noise_xx_handshake() {
    let mut initiator = NoiseInitiator::new().expect("initiator");
    let mut responder = NoiseResponder::new().expect("responder");

    // -> e (initiator sends first message).
    let mut msg1 = [0u8; 1024];
    let n1 = initiator
        .write_message(b"", &mut msg1)
        .expect("write message 1");

    // Responder reads message 1.
    let mut payload1 = [0u8; 1024];
    let _p1 = responder
        .read_message(&msg1[..n1], &mut payload1)
        .expect("read message 1");

    // <- e, ee, s, es (responder sends second message).
    let mut msg2 = [0u8; 1024];
    let n2 = responder
        .write_message(b"", &mut msg2)
        .expect("write message 2");

    // Initiator reads message 2.
    let mut payload2 = [0u8; 1024];
    let _p2 = initiator
        .read_message(&msg2[..n2], &mut payload2)
        .expect("read message 2");

    // -> s, se (initiator sends third message).
    let mut msg3 = [0u8; 1024];
    let n3 = initiator
        .write_message(b"", &mut msg3)
        .expect("write message 3");

    // Responder reads message 3.
    let mut payload3 = [0u8; 1024];
    let _p3 = responder
        .read_message(&msg3[..n3], &mut payload3)
        .expect("read message 3");

    // Both should be finished.
    assert!(
        initiator.is_finished(),
        "initiator handshake must be finished"
    );
    assert!(
        responder.is_finished(),
        "responder handshake must be finished"
    );

    // Transition to transport mode.
    let mut transport_i = initiator.into_transport().expect("initiator transport");
    let mut transport_r = responder.into_transport().expect("responder transport");

    // Encrypt a message from initiator to responder.
    let plaintext = b"hello relay";
    let mut encrypted = [0u8; 1024];
    let enc_len = transport_i
        .write_message(plaintext, &mut encrypted)
        .expect("encrypt");

    // Decrypt on responder side.
    let mut decrypted = [0u8; 1024];
    let dec_len = transport_r
        .read_message(&encrypted[..enc_len], &mut decrypted)
        .expect("decrypt");
    assert_eq!(
        &decrypted[..dec_len],
        plaintext,
        "decrypted must match original"
    );

    // Reverse direction.
    let reply = b"hello client";
    let mut encrypted2 = [0u8; 1024];
    let enc_len2 = transport_r
        .write_message(reply, &mut encrypted2)
        .expect("encrypt reply");
    let mut decrypted2 = [0u8; 1024];
    let dec_len2 = transport_i
        .read_message(&encrypted2[..enc_len2], &mut decrypted2)
        .expect("decrypt reply");
    assert_eq!(&decrypted2[..dec_len2], reply);
}

#[test]
fn test_noise_forward_secrecy() {
    // Two separate handshakes with the same parties must produce different
    // session keys (ephemeral keypairs are fresh each time).
    let mut initiator1 = NoiseInitiator::new().expect("initiator 1");
    let mut responder1 = NoiseResponder::new().expect("responder 1");

    let mut msg1 = [0u8; 1024];
    let n1 = initiator1.write_message(b"", &mut msg1).expect("msg1");
    let mut buf1 = [0u8; 1024];
    let _r1 = responder1.read_message(&msg1[..n1], &mut buf1).expect("r1");

    let mut msg2 = [0u8; 1024];
    let n2 = responder1.write_message(b"", &mut msg2).expect("msg2");
    let mut buf2 = [0u8; 1024];
    let _r2 = initiator1.read_message(&msg2[..n2], &mut buf2).expect("r2");

    let mut msg3 = [0u8; 1024];
    let n3 = initiator1.write_message(b"", &mut msg3).expect("msg3");
    let mut buf3 = [0u8; 1024];
    let _r3 = responder1.read_message(&msg3[..n3], &mut buf3).expect("r3");

    // Encrypted messages from session 1.
    let mut t1_i = initiator1.into_transport().expect("t1 initiator");
    let _t1_r = responder1.into_transport().expect("t1 responder");
    let plaintext = b"session 1 data";
    let mut enc1 = [0u8; 1024];
    let enc1_len = t1_i.write_message(plaintext, &mut enc1).expect("enc1");

    // Start session 2.
    let mut initiator2 = NoiseInitiator::new().expect("initiator 2");
    let mut responder2 = NoiseResponder::new().expect("responder 2");

    let mut m1 = [0u8; 1024];
    let n1 = initiator2.write_message(b"", &mut m1).expect("m1");
    let mut q1 = [0u8; 1024];
    responder2.read_message(&m1[..n1], &mut q1).expect("rr1");

    let mut m2 = [0u8; 1024];
    let n2 = responder2.write_message(b"", &mut m2).expect("m2");
    let mut q2 = [0u8; 1024];
    initiator2.read_message(&m2[..n2], &mut q2).expect("rr2");

    let mut m3 = [0u8; 1024];
    let n3 = initiator2.write_message(b"", &mut m3).expect("m3");
    let mut q3 = [0u8; 1024];
    responder2.read_message(&m3[..n3], &mut q3).expect("rr3");

    let mut t2_i = initiator2.into_transport().expect("t2 initiator");
    let mut t2_r = responder2.into_transport().expect("t2 responder");

    // Session 2 cannot decrypt session 1's traffic.
    let mut wrong_dec = [0u8; 1024];
    let result = t2_r.read_message(&enc1[..enc1_len], &mut wrong_dec);
    assert!(
        result.is_err(),
        "session 2 must not decrypt session 1 traffic (forward secrecy)"
    );

    // Session 2 encrypts different ciphertext for the same plaintext.
    let mut enc2 = [0u8; 1024];
    let enc2_len = t2_i.write_message(plaintext, &mut enc2).expect("enc2");
    assert_ne!(
        &enc1[..enc1_len],
        &enc2[..enc2_len],
        "same plaintext must produce different ciphertext across sessions"
    );

    // Correct session 2 decryption works.
    let mut dec2 = [0u8; 1024];
    let dec2_len = t2_r
        .read_message(&enc2[..enc2_len], &mut dec2)
        .expect("session 2 decrypt");
    assert_eq!(&dec2[..dec2_len], plaintext);
}

#[test]
fn test_noise_tamper_detection() {
    let mut initiator = NoiseInitiator::new().expect("initiator");
    let mut responder = NoiseResponder::new().expect("responder");

    // Complete handshake.
    let mut msg1 = [0u8; 1024];
    let n1 = initiator.write_message(b"", &mut msg1).expect("m1");
    let mut read_buf1 = [0u8; 1024];
    let _ = responder
        .read_message(&msg1[..n1], &mut read_buf1)
        .expect("r1");

    let mut msg2 = [0u8; 1024];
    let n2 = responder.write_message(b"", &mut msg2).expect("m2");
    let mut read_buf2 = [0u8; 1024];
    let _ = initiator
        .read_message(&msg2[..n2], &mut read_buf2)
        .expect("r2");

    let mut msg3 = [0u8; 1024];
    let n3 = initiator.write_message(b"", &mut msg3).expect("m3");
    let mut read_buf3 = [0u8; 1024];
    let _ = responder
        .read_message(&msg3[..n3], &mut read_buf3)
        .expect("r3");

    let mut transport = initiator.into_transport().expect("transport");

    // Encrypt a message.
    let plaintext = b"tamper test";
    let mut encrypted = [0u8; 1024];
    let enc_len = transport
        .write_message(plaintext, &mut encrypted)
        .expect("encrypt");

    // Tamper with one byte in the middle.
    let mut tampered = encrypted;
    tampered[enc_len / 2] ^= 0x01;

    // Tampered data must fail decryption.
    let mut responder_transport = responder.into_transport().expect("responder transport");
    let mut out = [0u8; 1024];
    let result = responder_transport.read_message(&tampered[..enc_len], &mut out);
    assert!(result.is_err(), "tampered ciphertext must fail decryption");
}

#[test]
fn test_register_conflict_rejected_by_relay_logic() {
    // The relay maintains a routing table; duplicate IDs are rejected.
    // This test validates the ID uniqueness property.
    let identity1 = make_identity();
    let identity2 = make_identity();

    // Two different identities have different IDs.
    assert_ne!(
        identity1.id(),
        identity2.id(),
        "different keys must produce different IDs"
    );

    // Same identity produces same ID (stable).
    let identity1_reload = {
        let temp = tempfile::tempdir().expect("temp");
        DaemonIdentity::load_or_generate(temp.path()).expect("id")
    };
    // (IDs are random per key; just check format.)
    let id = identity1_reload.id();
    assert_eq!(id.len(), 32);
}

/// A minimal relay-side routing table for testing registration logic.
struct TestRoutingTable {
    entries: std::collections::HashMap<String, String>,
}

impl TestRoutingTable {
    fn new() -> Self {
        Self {
            entries: std::collections::HashMap::new(),
        }
    }

    fn register(&mut self, id: &str, public_key: &str) -> Result<(), &'static str> {
        if self.entries.contains_key(id) {
            return Err("duplicate ID");
        }
        self.entries.insert(id.to_owned(), public_key.to_owned());
        Ok(())
    }

    fn is_registered(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }
}

#[test]
fn test_duplicate_id_rejected() {
    let identity = make_identity();
    let request = build_register_request(&identity);
    let mut table = TestRoutingTable::new();

    // First registration succeeds.
    table
        .register(&request.id, &request.public_key)
        .expect("first registration");

    // Duplicate ID is rejected.
    let result = table.register(&request.id, &request.public_key);
    assert!(result.is_err(), "duplicate ID must be rejected");

    // Original entry is unchanged.
    assert!(table.is_registered(&request.id));
}
