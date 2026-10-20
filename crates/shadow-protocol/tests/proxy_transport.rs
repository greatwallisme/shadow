//! Contract 234 transport tests: the proxy wire behaviour of
//! `shadow_protocol::http` and `shadow_protocol::proxy` against loopback
//! proxy servers.
//!
//! The process-wide plan is a shared cell (the proxy is a process policy), so
//! every test takes [`PLAN_LOCK`] before installing and clears it afterwards.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use shadow_protocol::proxy::{
    ProxyEndpoint, ProxyPlan, ProxyTarget, install_plan, negotiate_tunnel,
};

static PLAN_LOCK: Mutex<()> = Mutex::new(());

/// Serializes plan installation and clears the plan on drop.
struct PlanGuard<'a> {
    _lock: MutexGuard<'a, ()>,
}

impl PlanGuard<'_> {
    fn install(plan: Option<ProxyPlan>) -> Self {
        let lock = PLAN_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        install_plan(plan);
        Self { _lock: lock }
    }
}

impl Drop for PlanGuard<'_> {
    fn drop(&mut self) {
        install_plan(None);
    }
}

fn plan(url: &str) -> ProxyPlan {
    ProxyPlan::build(Some(url), None, &|_| None)
        .expect("proxy plan builds")
        .expect("proxy configured")
}

/// Spawns the target HTTP server, returning its port and a hit counter.
fn target_server(body: &'static str) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("target binds");
    let port = listener.local_addr().expect("addr").port();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut stream = stream;
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (port, hits)
}

/// Spawns a recording forward proxy: records the request line (absolute form)
/// and returns a canned response.
fn recording_http_proxy() -> (u16, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("proxy binds");
    let port = listener.local_addr().expect("addr").port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = tx.send(line.trim_end().to_owned());
            // Drain the head so the client's write completes.
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
            }
            let mut stream = reader.into_inner();
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            );
        }
    });
    (port, rx)
}

#[test]
fn test_http_proxy_absolute_form() {
    let (proxy_port, recorded) = recording_http_proxy();
    let _guard = PlanGuard::install(Some(plan(&format!("http://127.0.0.1:{proxy_port}"))));
    // The target is deliberately non-loopback: the loopback TARGET itself is
    // excluded by the built-in rule, and this test is about the request line.
    let response = shadow_protocol::http::request(
        "GET",
        "http://example.test/x?y=1",
        &[],
        None,
        Duration::from_secs(5),
    )
    .expect("proxied request succeeds");
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello");
    let line = recorded
        .recv_timeout(Duration::from_secs(5))
        .expect("recorded");
    assert_eq!(
        line, "GET http://example.test/x?y=1 HTTP/1.1",
        "a plaintext target rides the proxy in absolute form"
    );
}

#[test]
fn test_https_proxy_connect_tunnel_and_auth() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("proxy binds");
    let port = listener.local_addr().expect("addr").port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                head.extend_from_slice(line.as_bytes());
            }
            let _ = tx.send(String::from_utf8_lossy(&head).into_owned());
            let _ = stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
            // Hold the tunnel briefly so the client's TLS attempt against the
            // non-TLS peer is observed as a TLS error, not a connect error.
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let endpoint =
        ProxyEndpoint::parse(&format!("http://user:pass@127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new(
        "example.test".to_owned(),
        443,
        "example.test:443".to_owned(),
        true,
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "https://example.test/x",
    )
    .expect("tunnel established");
    let head = rx.recv_timeout(Duration::from_secs(5)).expect("recorded");
    assert!(
        head.starts_with("CONNECT example.test:443 HTTP/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains("Host: example.test:443\r\n"), "{head}");
    assert!(head.contains("Proxy-Authorization: Basic "), "{head}");
    assert!(
        !head.contains("pass"),
        "the password never rides a proxy header verbatim"
    );
}

#[test]
fn test_proxy_connect_auth_refusal() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("proxy binds");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buffer = [0_u8; 2048];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n",
            );
        }
    });
    let endpoint = ProxyEndpoint::parse(&format!("http://127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new(
        "example.test".to_owned(),
        443,
        "example.test:443".to_owned(),
        true,
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    let error = negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "https://example.test/x",
    )
    .expect_err("407 refused");
    assert!(error.contains("407"), "{error}");
    assert!(error.contains(&format!("127.0.0.1:{port}")), "{error}");
}

/// A minimal SOCKS5 server: greeting, optional RFC 1929 auth, CONNECT.
/// Reports `ATYP` (and the requested authority) on `tx`.
fn socks5_server(require_auth: bool, reply_code: u8) -> (u16, std::sync::mpsc::Receiver<String>) {
    socks5_server_with_reply(
        require_auth,
        reply_code,
        vec![0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x1f, 0x90],
    )
}

/// [`socks5_server`] with an explicit CONNECT reply body, so the
/// domain-shaped `BND.ADDR` arm (`ATYP=3`) can be exercised.
fn socks5_server_with_reply(
    require_auth: bool,
    reply_code: u8,
    reply: Vec<u8>,
) -> (u16, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("socks binds");
    let port = listener.local_addr().expect("addr").port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut greeting = [0_u8; 2];
            stream.read_exact(&mut greeting).expect("greeting");
            let mut methods = vec![0_u8; usize::from(greeting[1])];
            stream.read_exact(&mut methods).expect("methods");
            if require_auth {
                stream.write_all(&[0x05, 0x02]).expect("method");
                let mut auth_head = [0_u8; 2];
                stream.read_exact(&mut auth_head).expect("auth head");
                let mut username = vec![0_u8; usize::from(auth_head[1])];
                stream.read_exact(&mut username).expect("username");
                let mut plen = [0_u8; 1];
                stream.read_exact(&mut plen).expect("plen");
                let mut password = vec![0_u8; usize::from(plen[0])];
                stream.read_exact(&mut password).expect("password");
                let ok = username == b"user" && password == b"pass";
                stream
                    .write_all(&[0x01, u8::from(!ok)])
                    .expect("auth reply");
                if !ok {
                    let _ = tx.send("auth-failed".to_owned());
                    return;
                }
            } else {
                stream.write_all(&[0x05, 0x00]).expect("method");
            }
            let mut head = [0_u8; 4];
            stream.read_exact(&mut head).expect("connect head");
            let atyp = head[3];
            let target = match atyp {
                0x01 => {
                    let mut address = [0_u8; 4];
                    stream.read_exact(&mut address).expect("ipv4");
                    format!(
                        "{}.{}.{}.{}",
                        address[0], address[1], address[2], address[3]
                    )
                }
                0x03 => {
                    let mut length = [0_u8; 1];
                    stream.read_exact(&mut length).expect("len");
                    let mut name = vec![0_u8; usize::from(length[0])];
                    stream.read_exact(&mut name).expect("name");
                    String::from_utf8_lossy(&name).into_owned()
                }
                0x04 => {
                    let mut address = [0_u8; 16];
                    stream.read_exact(&mut address).expect("ipv6");
                    "ipv6".to_owned()
                }
                other => {
                    let _ = tx.send(format!("unexpected-atyp:{other:#04x}"));
                    return;
                }
            };
            let mut port = [0_u8; 2];
            stream.read_exact(&mut port).expect("port");
            let _ = tx.send(format!("{atyp}:{target}:{}", u16::from_be_bytes(port)));
            let mut reply = reply;
            reply[1] = reply_code;
            stream.write_all(&reply).expect("connect reply");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    (port, rx)
}

#[test]
fn test_socks5_handshake_direct() {
    let (port, recorded) = socks5_server(false, 0x00);
    let endpoint = ProxyEndpoint::parse(&format!("socks5h://127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new(
        "example.test".to_owned(),
        443,
        "example.test:443".to_owned(),
        true,
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "https://example.test/x",
    )
    .expect("socks tunnel");
    assert_eq!(
        recorded
            .recv_timeout(Duration::from_secs(5))
            .expect("recorded"),
        "3:example.test:443",
        "socks5h hands the domain to the proxy"
    );
}

#[test]
fn test_socks5_and_socks5h_target_encoding() {
    // `socks5` resolves locally and sends an IPv4/IPv6 ATYP; `socks5h` hands
    // the name over. Same target, two different wire shapes.
    let (port, recorded) = socks5_server(false, 0x00);
    let endpoint = ProxyEndpoint::parse(&format!("socks5h://127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new(
        "localhost".to_owned(),
        443,
        "localhost:443".to_owned(),
        true,
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "https://localhost/x",
    )
    .expect("socks5h tunnel");
    assert_eq!(
        recorded
            .recv_timeout(Duration::from_secs(5))
            .expect("recorded"),
        "3:localhost:443",
        "socks5h sends the domain"
    );

    let (port, recorded) = socks5_server(false, 0x00);
    let endpoint = ProxyEndpoint::parse(&format!("socks5://127.0.0.1:{port}")).expect("endpoint");
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "https://localhost/x",
    )
    .expect("socks5 tunnel");
    let reply = recorded
        .recv_timeout(Duration::from_secs(5))
        .expect("recorded");
    assert!(
        reply.starts_with("1:") || reply.starts_with("4:"),
        "socks5 resolves locally and sends an address ATYP: {reply}"
    );
}

#[test]
fn test_socks5_domain_shaped_reply_is_accepted() {
    // A SOCKS5 server may answer with a domain BND.ADDR (`ATYP=3`). The
    // client used to hand a 4-byte prefix to the reply-length helper, so
    // every such reply failed as "short SOCKS5 connect reply".
    let mut reply = vec![0x05, 0x00, 0x00, 0x03, 9];
    reply.extend_from_slice(b"localhost");
    reply.extend_from_slice(&0_u16.to_be_bytes());
    let (port, _recorded) = socks5_server_with_reply(false, 0x00, reply);
    let endpoint = ProxyEndpoint::parse(&format!("socks5h://127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new(
        "example.test".to_owned(),
        443,
        "example.test:443".to_owned(),
        true,
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "https://example.test/x",
    )
    .expect("the domain-shaped BND.ADDR reply establishes the tunnel");
}

#[test]
fn test_socks5_authenticated_greeting_offers_only_userpass() {
    // The greeting must not offer no-auth when credentials are configured:
    // a dual-method proxy would pick it and drop the operator's credentials.
    let (port, _recorded) = socks5_server(true, 0x00);
    let endpoint =
        ProxyEndpoint::parse(&format!("socks5://user:pass@127.0.0.1:{port}")).expect("endpoint");
    assert_eq!(
        endpoint.socks5_greeting(),
        vec![0x05, 0x01, 0x02],
        "only the configured method is offered"
    );
}

#[test]
fn test_socks5_userpass_auth() {
    let (port, recorded) = socks5_server(true, 0x00);
    let endpoint =
        ProxyEndpoint::parse(&format!("socks5://user:pass@127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new("127.0.0.1".to_owned(), 80, "127.0.0.1:80".to_owned(), false);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "http://127.0.0.1/x",
    )
    .expect("authenticated tunnel");
    assert_eq!(
        recorded
            .recv_timeout(Duration::from_secs(5))
            .expect("recorded"),
        "1:127.0.0.1:80",
        "socks5 resolves the name locally and sends an IPv4 ATYP"
    );
}

#[test]
fn test_socks5_auth_failure() {
    let (port, recorded) = socks5_server(true, 0x00);
    let endpoint =
        ProxyEndpoint::parse(&format!("socks5://user:wrong@127.0.0.1:{port}")).expect("endpoint");
    let target = ProxyTarget::new("127.0.0.1".to_owned(), 80, "127.0.0.1:80".to_owned(), false);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connects");
    let error = negotiate_tunnel(
        &endpoint,
        &target,
        &mut stream,
        Duration::from_secs(5),
        "http://127.0.0.1/x",
    )
    .expect_err("auth refused");
    assert!(error.contains("authentication failed"), "{error}");
    assert_eq!(
        recorded
            .recv_timeout(Duration::from_secs(5))
            .expect("recorded"),
        "auth-failed"
    );
}

#[test]
fn test_proxy_unreachable_does_not_fall_back() {
    // Reserve a port then drop the listener so the connect is refused.
    let dead = TcpListener::bind("127.0.0.1:0").expect("reserve");
    let dead_port = dead.local_addr().expect("addr").port();
    drop(dead);
    let (target_port, hits) = target_server("should-not-reach");
    let _guard = PlanGuard::install(Some(plan(&format!("http://127.0.0.1:{dead_port}"))));
    let error = shadow_protocol::http::request(
        "GET",
        &format!("http://192.0.2.10:{target_port}/x"),
        &[],
        None,
        Duration::from_secs(2),
    )
    .expect_err("proxy refused");
    assert!(error.contains("proxy"), "{error}");
    assert!(error.contains(&format!("127.0.0.1:{dead_port}")), "{error}");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the target must never be dialed directly"
    );
}

#[test]
fn test_loopback_bypasses_configured_proxy() {
    // A dead proxy would fail the request; reaching the loopback target
    // proves the built-in exclusion applies even with a plan installed.
    let dead = TcpListener::bind("127.0.0.1:0").expect("reserve");
    let dead_port = dead.local_addr().expect("addr").port();
    drop(dead);
    let (target_port, hits) = target_server("direct-hit");
    let _guard = PlanGuard::install(Some(plan(&format!("http://127.0.0.1:{dead_port}"))));
    let response = shadow_protocol::http::request(
        "GET",
        &format!("http://127.0.0.1:{target_port}/x"),
        &[],
        None,
        Duration::from_secs(5),
    )
    .expect("loopback is direct");
    assert_eq!(response.body, b"direct-hit");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn test_no_proxy_env_is_honored() {
    // `NO_PROXY` reaches the plan through `ProxyPlan::build`'s environment
    // lookup; a matching host then bypasses a dead proxy.
    let dead = TcpListener::bind("127.0.0.1:0").expect("reserve");
    let dead_port = dead.local_addr().expect("addr").port();
    drop(dead);
    let (target_port, hits) = target_server("no-proxy-hit");
    let lookup = |name: &str| match name {
        "HTTP_PROXY" => Some(format!("http://127.0.0.1:{dead_port}")),
        "NO_PROXY" => Some("192.0.2.0/24".to_owned()),
        _ => None,
    };
    let plan = ProxyPlan::build(None, None, &lookup)
        .expect("builds")
        .expect("env");
    let _guard = PlanGuard::install(Some(plan));
    let response = shadow_protocol::http::request(
        "GET",
        &format!("http://192.0.2.10:{target_port}/x"),
        &[],
        None,
        Duration::from_secs(2),
    );
    // 192.0.2.0/24 is in NO_PROXY, so the request is DIRECT to an unroutable
    // address: it must fail with a DIRECT connect error, never a proxy error.
    let error = response.expect_err("unroutable direct target");
    assert!(
        !error.contains("proxy"),
        "NO_PROXY must bypass the proxy: {error}"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
}
