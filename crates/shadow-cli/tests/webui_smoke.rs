//! Smoke test for the real `shadow serve` binary's Web UI.
//!
//! The in-process layer (`shadow-server/tests/webui_e2e.rs`) drives the same
//! gates against the router alone, which keeps them fast enough to run on
//! every commit. This layer answers the other question: does the **CLI
//! assembly** (provider resolution, prompt layers, permission gate, the
//! session sink) still produce a page a browser can use?
//!
//! It is deliberately shallow — start the real binary, open the page, assert
//! the empty state is there and the console is clean. Anything deeper belongs
//! in the in-process layer, where a failure names a component instead of a
//! process.
//!
//! The CDP harness is the SAME file the in-process layer uses (`#[path]`), so
//! the two layers cannot drift on how a browser is launched or how a console
//! error is detected.

#[path = "../../shadow-server/tests/webui_e2e/mod.rs"]
#[allow(
    dead_code,
    reason = "the shared harness covers both layers; this one exercises only the launch/evaluate/errors path"
)]
mod webui_e2e;

use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use webui_e2e::Browser;

/// A serve child process killed on drop, so a failed assertion leaks nothing.
struct ServeChild(Option<Child>);

impl Drop for ServeChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct TempGuard(std::path::PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

/// A free port, taken by binding and immediately released.
///
/// The serve binary binds this a moment later; the window is small enough for
/// a test and avoids pinning a port for the whole suite.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("free port")
        .port()
}

#[test]
fn test_real_serve_binary_serves_a_usable_webui() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));

    let root = std::env::temp_dir().join(format!("shadow-webui-smoke-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("temp root");
    let _root_guard = TempGuard(root.clone());

    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_shadow"))
        .arg("serve")
        .arg("--addr")
        .arg(&addr)
        .current_dir(&root)
        .env("SHADOW_SERVE_TOKEN", "smoke-token")
        // A serve started inside the test must not pick up the developer's
        // project layer (a real provider config would make the smoke test
        // depend on credentials).
        .env_remove("SHADOW_VAULT_PASSPHRASE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("shadow serve spawns");

    // The binary prints "shadow: serving on http://<addr>" once the listener
    // holds the port; waiting for that line is the readiness signal (a bare
    // TCP connect would race the accept loop).
    let stdout = child.stdout.take().expect("stdout");
    let mut lines = BufReader::new(stdout).lines();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut ready = false;
    while Instant::now() < deadline {
        let Some(Ok(line)) = lines.next() else { break };
        if line.contains("shadow: serving on") {
            ready = true;
            break;
        }
    }
    let serve = ServeChild(Some(child));
    assert!(ready, "serve never announced its listening address");

    let rt = runtime();
    let origin = format!("http://{addr}");
    let mut browser = rt
        .block_on(async {
            let mut browser = Browser::launch().await?;
            browser.set_viewport(1280, 900).await?;
            browser
                .navigate(&format!("{origin}/?token=smoke-token"))
                .await?;
            Ok::<_, String>(browser)
        })
        .expect("open the real binary's page");

    // Give late resource errors a moment, then assert the two facts this
    // layer exists for: the page rendered its empty state, and nothing threw.
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(600)).await;
    });
    let probe = rt
        .block_on(browser.evaluate(
            "JSON.stringify({\
               emptyState: !!document.querySelector('#empty-state'),\
               title: document.title\
             })",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(probe.as_str().expect("string payload")).expect("json");
    assert_eq!(
        parsed["emptyState"], true,
        "the real binary must serve a page with its empty state: {parsed}"
    );
    let errors = browser.console_errors();
    assert!(
        errors.is_empty(),
        "the real binary's page logged errors: {errors:#?}"
    );

    drop(serve);
}
