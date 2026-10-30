//! Tests for the Noise transport framing layer.

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::frame::{MAX_MESSAGE_SIZE, recv_message, send_message};
use crate::protocol::{NoiseInitiator, NoiseResponder};

/// Complete a Noise_XX handshake in memory and return both transports.
fn handshake() -> (
    crate::protocol::NoiseTransport,
    crate::protocol::NoiseTransport,
) {
    let mut initiator = NoiseInitiator::new().expect("initiator");
    let mut responder = NoiseResponder::new().expect("responder");

    let mut msg1 = [0u8; 1024];
    let n1 = initiator.write_message(b"", &mut msg1).expect("msg1");
    let mut p1 = [0u8; 1024];
    responder
        .read_message(&msg1[..n1], &mut p1)
        .expect("read msg1");

    let mut msg2 = [0u8; 1024];
    let n2 = responder.write_message(b"", &mut msg2).expect("msg2");
    let mut p2 = [0u8; 1024];
    initiator
        .read_message(&msg2[..n2], &mut p2)
        .expect("read msg2");

    let mut msg3 = [0u8; 1024];
    let n3 = initiator.write_message(b"", &mut msg3).expect("msg3");
    let mut p3 = [0u8; 1024];
    responder
        .read_message(&msg3[..n3], &mut p3)
        .expect("read msg3");

    (
        initiator.into_transport().expect("initiator transport"),
        responder.into_transport().expect("responder transport"),
    )
}

#[tokio::test]
async fn test_roundtrip_over_tcp() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut responder = NoiseResponder::new().expect("responder");
        let mut msg1 = [0u8; 1024];
        let n1 = stream.read(&mut msg1).await.expect("read msg1");
        let mut p1 = [0u8; 1024];
        responder
            .read_message(&msg1[..n1], &mut p1)
            .expect("responder read msg1");
        let mut msg2 = [0u8; 1024];
        let n2 = responder.write_message(b"", &mut msg2).expect("msg2");
        stream.write_all(&msg2[..n2]).await.expect("write msg2");
        let mut msg3 = [0u8; 1024];
        let n3 = stream.read(&mut msg3).await.expect("read msg3");
        let mut p3 = [0u8; 1024];
        responder
            .read_message(&msg3[..n3], &mut p3)
            .expect("responder read msg3");
        let mut server_t = responder.into_transport().expect("responder transport");
        let msg = recv_message(&mut server_t, &mut stream)
            .await
            .expect("recv")
            .expect("one frame");
        send_message(&mut server_t, &mut stream, &msg)
            .await
            .expect("send");
    });

    // Client handshake over the live socket.
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let mut initiator = NoiseInitiator::new().expect("initiator");
    let mut msg1 = [0u8; 1024];
    let n1 = initiator.write_message(b"", &mut msg1).expect("msg1");
    stream.write_all(&msg1[..n1]).await.expect("write msg1");
    let mut msg2 = [0u8; 1024];
    let n2 = stream.read(&mut msg2).await.expect("read msg2");
    let mut p2 = [0u8; 1024];
    initiator
        .read_message(&msg2[..n2], &mut p2)
        .expect("initiator read msg2");
    let mut msg3 = [0u8; 1024];
    let n3 = initiator.write_message(b"", &mut msg3).expect("msg3");
    stream.write_all(&msg3[..n3]).await.expect("write msg3");
    let mut client_t = initiator.into_transport().expect("initiator transport");
    send_message(&mut client_t, &mut stream, b"ping")
        .await
        .expect("send");
    let reply = recv_message(&mut client_t, &mut stream)
        .await
        .expect("recv")
        .expect("one frame");
    assert_eq!(reply, b"ping");

    server.await.expect("server task");
}

#[tokio::test]
async fn test_eof_returns_none() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("accept");
        // Drop immediately: clean EOF with no frame.
    });

    let (mut client_t, _server_t) = handshake();
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let result = recv_message(&mut client_t, &mut stream)
        .await
        .expect("clean EOF must not error");
    assert!(result.is_none(), "clean EOF must yield None");

    server.await.expect("server task");
}

#[tokio::test]
async fn test_oversized_frame_rejected() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream
            .write_all(&u32::MAX.to_le_bytes())
            .await
            .expect("write bogus length");
        stream.flush().await.expect("flush");
    });

    let (mut client_t, _server_t) = handshake();
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let err = recv_message(&mut client_t, &mut stream)
        .await
        .expect_err("oversized frame must error");
    assert!(
        err.to_string().contains("invalid frame length"),
        "error must name the invalid frame length: {err}"
    );

    server.await.expect("server task");
}

#[tokio::test]
async fn test_zero_length_frame_rejected() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        stream
            .write_all(&0u32.to_le_bytes())
            .await
            .expect("write zero length");
        stream.flush().await.expect("flush");
    });

    let (mut client_t, _server_t) = handshake();
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let err = recv_message(&mut client_t, &mut stream)
        .await
        .expect_err("zero-length frame must error");
    assert!(
        err.to_string().contains("invalid frame length"),
        "error must name the invalid frame length: {err}"
    );

    server.await.expect("server task");
}

#[test]
fn test_max_message_size_covers_browser_chunk() {
    // A single frame must hold a full browser relay chunk plus Noise tag.
    // Compile-time assertion so the property is checked at build time, not
    // just at test time.
    const {
        assert!(
            MAX_MESSAGE_SIZE >= 16 * 1024 + 16,
            "MAX_MESSAGE_SIZE must cover 16 KiB chunk + Noise tag"
        );
    }
}
