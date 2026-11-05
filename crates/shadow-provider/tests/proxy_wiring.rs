//! Contract 234 wiring tests: a configured proxy reaches the provider reqwest
//! client. The client is opaque, so the test asserts the WIRE effect: the
//! loopback proxy records the request a real provider dispatch produces.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shadow_protocol::ProxyPlan;
use shadow_provider::Provider as _;
use shadow_provider::provider::{ChatMessage, ChatRequest};

/// A recording proxy that answers every request with a canned body.
struct RecordingProxy {
    addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    hits: Arc<AtomicUsize>,
}

fn spawn_recording_proxy(body: &'static str) -> RecordingProxy {
    let listener = TcpListener::bind("127.0.0.1:0").expect("proxy binds");
    let addr = listener.local_addr().expect("addr");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let hits = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::clone(&requests);
    let counter = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            counter.fetch_add(1, Ordering::SeqCst);
            serve_one(stream, body, &recorded);
        }
    });
    RecordingProxy {
        addr,
        requests,
        hits,
    }
}

fn serve_one(mut stream: TcpStream, body: &'static str, recorded: &Arc<Mutex<Vec<String>>>) {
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
                if let Some(head_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..head_end]).to_ascii_lowercase();
                    let content_length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if raw.len() >= head_end + 4 + content_length {
                        break;
                    }
                }
            }
        }
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    if let Some(line) = text.lines().next() {
        recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(line.to_owned());
    }
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn plan(addr: std::net::SocketAddr) -> ProxyPlan {
    ProxyPlan::build(Some(&format!("http://{addr}")), None, &|_| None)
        .expect("builds")
        .expect("configured")
}

#[tokio::test]
async fn test_provider_client_uses_proxy() {
    // The answer shape only has to end the stream; the assertion is about the
    // request REACHING the proxy, which happens before any stream parsing.
    let proxy = spawn_recording_proxy("{\"error\":\"proxied\"}");
    let mut config = shadow_provider::deepseek::DeepSeekConfig::new("deepseek-v4-flash");
    config.base_url = "http://api.deepseek.invalid/v1".to_owned();
    config.api_key = Some(shadow_provider::credential::Secret::new(
        "sk-test".to_owned(),
    ));
    config.proxy = Some(plan(proxy.addr));
    config.max_retries = 0;
    let provider = shadow_provider::deepseek::DeepSeekProvider::new(config);
    let request = ChatRequest {
        model: "deepseek-v4-flash".to_owned(),
        messages: vec![ChatMessage {
            role: "user".to_owned(),
            content: Some("hi".to_owned()),
            content_parts: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
        }],
        tools: None,
        max_tokens: None,
        stream: true,
        skip_cache_write: false,
        session_id: None,
    };
    let _ = provider.stream_chat(request).await;
    assert_eq!(
        proxy.hits.load(Ordering::SeqCst),
        1,
        "the provider request must reach the proxy"
    );
    let requests = proxy
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let line = requests.first().expect("recorded request");
    assert!(
        line.starts_with("POST http://api.deepseek.invalid/v1/chat/completions"),
        "a plaintext provider endpoint is forwarded in absolute form: {line}"
    );
}

#[test]
fn test_proxy_plan_is_direct_without_config_or_env() {
    // The plan builder never invents a proxy: an empty config and an empty
    // environment yield `None`, which the reqwest projection turns into an
    // explicit-direct client.
    assert!(
        ProxyPlan::build(None, None, &|_| None)
            .expect("builds")
            .is_none()
    );
}
