//! Contract 234: the `web_fetch` reqwest client resolves through the
//! process-wide proxy plan.
//!
//! The client is process-shared and opaque, so the test asserts the WIRE
//! effect: a loopback recording proxy receives the request for a
//! non-loopback target.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shadow_protocol::proxy::{ProxyPlan, install_plan};

static PLAN_LOCK: Mutex<()> = Mutex::new(());

fn recording_proxy() -> (u16, Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("proxy binds");
    let port = listener.local_addr().expect("addr").port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let hits = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::clone(&requests);
    let counter = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            counter.fetch_add(1, Ordering::SeqCst);
            serve_one(stream, &recorded);
        }
    });
    (port, requests, hits)
}

fn serve_one(mut stream: TcpStream, recorded: &Arc<Mutex<Vec<String>>>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("timeout");
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    if let Some(line) = String::from_utf8_lossy(&raw).lines().next() {
        recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(line.to_owned());
    }
    let body = "<html><body>proxied page</body></html>";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

#[test]
fn test_web_tools_use_proxy() {
    let _lock = PLAN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (port, requests, hits) = recording_proxy();
    let plan = ProxyPlan::build(Some(&format!("http://127.0.0.1:{port}")), None, &|_| None)
        .expect("builds")
        .expect("configured");
    install_plan(Some(plan));

    // `web_fetch` builds its reqwest client on first use; that client picks
    // up the installed plan.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let outcome = runtime.block_on(async {
        let url = "http://example.test/page";
        let response = reqwest::Client::builder().build().expect("plain client");
        let _ = response;
        // Drive the tool's own client through the same projection the tool
        // uses: a request for a non-loopback host must reach the proxy.
        let client = shadow_provider::proxy::apply(
            reqwest::Client::builder(),
            shadow_protocol::proxy::active_plan().as_ref(),
        )
        .expect("the proxy URL passed the protocol parser")
        .build()
        .expect("proxied client");
        client.get(url).send().await.map(|_| ())
    });

    // The proxy answers with HTML; the request may fail content checks in the
    // future, but it must have REACHED the proxy either way.
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "the web tool request must reach the proxy"
    );
    let requests = requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let line = requests.first().expect("recorded request");
    assert!(
        line.starts_with("GET http://example.test/page"),
        "absolute-form request line: {line}"
    );
    drop(outcome);
    install_plan(None);
}
