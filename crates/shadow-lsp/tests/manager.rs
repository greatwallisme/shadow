//! Integration tests: the LspManager orchestration layer (contract 203):
//! routing, lazy spawn, document LRU, crash restarts, settings push and
//! start-failure isolation — driven by the JSON-scripted mock server.

use std::time::Duration;

use serde_json::{Value, json};
use shadow_lsp::{LspManager, LspServerConfig, LspServerState};

/// The mock server binary path (cargo builds it for this test target).
fn mock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_shadow-lsp-mock")
}

/// Builds a server config driving the mock binary with `script`; the method
/// log path is appended to the script and returned alongside.
fn mock_server(
    name: &str,
    dir: &std::path::Path,
    extensions: &[(&str, &str)],
    script: Value,
) -> (LspServerConfig, std::path::PathBuf) {
    let log = dir.join(format!("{name}.log"));
    let mut script = script;
    script["log"] = json!(log);
    let script_path = dir.join(format!("{name}-script.json"));
    std::fs::write(
        &script_path,
        serde_json::to_string_pretty(&script).expect("script serializes"),
    )
    .expect("script writes");
    let mut config = LspServerConfig::new(
        name,
        vec![
            mock_bin().to_owned(),
            script_path.to_string_lossy().into_owned(),
        ],
        extensions
            .iter()
            .map(|(extension, language)| (extension.to_string(), language.to_string()))
            .collect(),
    );
    config.startup_timeout = Duration::from_secs(2);
    config.shutdown_timeout = Duration::from_millis(300);
    (config, log)
}

/// Reads a mock method log (`None` when the file was never created).
fn read_log(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Counts one method's occurrences in a log.
fn count_method(log: &std::path::Path, method: &str) -> usize {
    read_log(log)
        .into_iter()
        .filter(|line| line == method)
        .count()
}

/// Polls `condition` every 10ms for up to 3s.
async fn wait_for(condition: impl Fn() -> bool) -> bool {
    for _ in 0..300 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Writes a small source file into the tempdir.
fn write_source(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "fn main() {}\n").expect("source writes");
    path
}

/// The mock script for crash-after-didOpen tests.
fn crash_on_did_open() -> Value {
    json!({"exit_after_notification": {"method": "textDocument/didOpen", "code": 1}})
}

#[tokio::test]
async fn test_lsp_route_first_registration_wins() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (first, first_log) = mock_server("first", dir.path(), &[("rs", "rust")], json!({}));
    let (second, second_log) = mock_server("second", dir.path(), &[("rs", "rust")], json!({}));
    let manager = LspManager::new(vec![first, second], 50);
    assert_eq!(manager.conflict_warnings().len(), 1, "one conflict warning");
    assert!(
        manager.conflict_warnings()[0].contains("second"),
        "the warning names the losing server: {}",
        manager.conflict_warnings()[0]
    );
    assert!(manager.routes_file(std::path::Path::new("x.rs")));

    let source = write_source(dir.path(), "a.rs");
    let document = manager
        .open_document(&source)
        .await
        .expect("opens on the first server");
    assert_eq!(
        document.server, "first",
        "the extension routes to the first registration"
    );
    assert!(wait_for(|| !read_log(&first_log).is_empty()).await);
    assert!(read_log(&first_log).contains(&"initialize".to_owned()));
    assert!(
        read_log(&second_log).is_empty(),
        "the second server never spawned"
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_lazy_spawn_on_first_file_access() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_server("lazy", dir.path(), &[("rs", "rust")], json!({}));
    let manager = LspManager::new(vec![config], 50);
    assert_eq!(
        manager.server_status("lazy").map(|status| status.state),
        Some(LspServerState::NotStarted)
    );
    assert!(
        !log.exists(),
        "building the manager spawned no process (lazy spawn)"
    );
    let source = write_source(dir.path(), "a.rs");
    manager
        .open_document(&source)
        .await
        .expect("first access starts the server");
    assert!(
        read_log(&log).contains(&"initialize".to_owned()),
        "the first file access spawned and handshook: {:?}",
        read_log(&log)
    );
    assert_eq!(
        manager.server_status("lazy").map(|status| status.state),
        Some(LspServerState::Ready)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_lru_eviction_sends_did_close() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_server("lru", dir.path(), &[("rs", "rust")], json!({}));
    let manager = LspManager::new(vec![config], 2);
    let a = write_source(dir.path(), "a.rs");
    let b = write_source(dir.path(), "b.rs");
    let c = write_source(dir.path(), "c.rs");
    manager.open_document(&a).await.expect("open a");
    manager.open_document(&b).await.expect("open b");
    manager.open_document(&c).await.expect("open c evicts a");
    assert!(
        wait_for(|| count_method(&log, "textDocument/didClose") == 1).await,
        "the eviction of the oldest document sent one didClose: {:?}",
        read_log(&log)
    );
    assert_eq!(count_method(&log, "textDocument/didOpen"), 3);
    // The evicted document re-opens on its next access.
    manager.open_document(&a).await.expect("evicted a re-opens");
    assert!(
        wait_for(|| count_method(&log, "textDocument/didOpen") == 4).await,
        "{:?}",
        read_log(&log)
    );
    assert!(
        wait_for(|| count_method(&log, "textDocument/didClose") == 2).await,
        "the re-open evicted the next-oldest with a second didClose: {:?}",
        read_log(&log)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_restart_exhaustion_permanent_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut config, log) =
        mock_server("flaky", dir.path(), &[("rs", "rust")], crash_on_did_open());
    config.max_restarts = 2;
    let manager = LspManager::new(vec![config], 50);
    let source = write_source(dir.path(), "a.rs");
    for cycle in 0..3 {
        let opened = manager.open_document(&source).await;
        assert!(
            opened.is_ok(),
            "cycle {cycle} opens before the budget runs out: {}",
            opened
                .err()
                .map_or(String::new(), |error| error.to_string())
        );
        assert!(
            wait_for(|| {
                !manager
                    .server_status("flaky")
                    .is_some_and(|status| status.client_active)
            })
            .await,
            "cycle {cycle}: the crash landed"
        );
    }
    let error = manager
        .open_document(&source)
        .await
        .expect_err("the third restart exceeds the budget");
    assert!(error.to_string().contains("permanently failed"), "{error}");
    let status = manager.server_status("flaky").expect("status");
    assert_eq!(status.state, LspServerState::Failed);
    assert_eq!(status.crash_restarts, 2, "the budget was fully consumed");
    let subsequent = manager
        .open_document(&source)
        .await
        .expect_err("fast failure");
    assert!(
        subsequent.to_string().contains("permanently failed"),
        "{subsequent}"
    );
    assert_eq!(
        count_method(&log, "initialize"),
        3,
        "initial start plus two crash restarts, then never again"
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_restart_disabled_fails_immediately() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut config, log) = mock_server("once", dir.path(), &[("rs", "rust")], crash_on_did_open());
    config.restart_on_crash = false;
    let manager = LspManager::new(vec![config], 50);
    let source = write_source(dir.path(), "a.rs");
    manager
        .open_document(&source)
        .await
        .expect("first open succeeds");
    assert!(
        wait_for(|| {
            !manager
                .server_status("once")
                .is_some_and(|status| status.client_active)
        })
        .await,
        "the crash landed"
    );
    let error = manager
        .open_document(&source)
        .await
        .expect_err("restart disabled fails immediately");
    assert!(error.to_string().contains("restart_on_crash"), "{error}");
    assert_eq!(
        count_method(&log, "initialize"),
        1,
        "no restart attempt was made"
    );
    assert_eq!(
        manager.server_status("once").map(|status| status.state),
        Some(LspServerState::Failed)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_settings_push_and_configuration_reply() {
    let dir = tempfile::tempdir().expect("tempdir");
    let response_log = dir.path().join("configuration-response.json");
    let script = json!({
        "client_requests": [{
            "after": "initialized",
            "request": {
                "method": "workspace/configuration",
                "params": {
                    "items": [
                        {"section": "rust-analyzer.check"},
                        {"section": "missing.section"},
                        {}
                    ]
                }
            },
            "response_log": response_log
        }]
    });
    let (mut config, log) = mock_server("configured", dir.path(), &[("rs", "rust")], script);
    config.settings = Some(
        json!({"rust-analyzer": {"check": {"command": "clippy"}, "cargo": {"features": "all"}}}),
    );
    let manager = LspManager::new(vec![config], 50);
    let source = write_source(dir.path(), "a.rs");
    manager
        .open_document(&source)
        .await
        .expect("starts with settings");
    assert!(
        wait_for(|| response_log.exists()).await,
        "the server pulled workspace/configuration"
    );
    assert!(
        read_log(&log).contains(&"workspace/didChangeConfiguration".to_owned()),
        "the settings push landed after start: {:?}",
        read_log(&log)
    );
    let response: Value =
        serde_json::from_str(&std::fs::read_to_string(&response_log).expect("response readable"))
            .expect("response parses");
    assert_eq!(
        response["result"],
        json!([
            {"command": "clippy"},
            Value::Null,
            {"rust-analyzer": {"check": {"command": "clippy"}, "cargo": {"features": "all"}}}
        ]),
        "sections resolve by dotted path; missing sections answer null; a section-less item gets the whole settings"
    );
    manager.shutdown_all().await;
}

/// Waits until the named server's attached client reports dead.
async fn wait_crash(manager: &LspManager, name: &str) -> bool {
    wait_for(|| {
        !manager
            .server_status(name)
            .is_some_and(|status| status.client_active)
    })
    .await
}

#[tokio::test]
async fn test_lsp_manual_restart_independent_counter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut config, log) = mock_server(
        "counted",
        dir.path(),
        &[("rs", "rust")],
        crash_on_did_open(),
    );
    config.max_restarts = 3;
    let manager = LspManager::new(vec![config], 50);
    let source = write_source(dir.path(), "a.rs");
    manager.open_document(&source).await.expect("start 1");
    assert!(wait_crash(&manager, "counted").await, "crash 1 landed");
    manager
        .open_document(&source)
        .await
        .expect("crash restart 1");
    assert!(wait_crash(&manager, "counted").await, "crash 2 landed");
    manager
        .restart_server("counted")
        .await
        .expect("manual restart 1");
    manager
        .restart_server("counted")
        .await
        .expect("manual restart 2");
    manager
        .open_document(&source)
        .await
        .expect("access after manual restarts");
    assert!(wait_crash(&manager, "counted").await, "crash 3 landed");
    manager
        .open_document(&source)
        .await
        .expect("crash restart 2");

    let status = manager.server_status("counted").expect("status");
    assert_eq!(status.manual_restarts, 2, "two operator restarts");
    assert_eq!(
        status.crash_restarts, 2,
        "crash restarts judge their own budget only — manual restarts never mix in"
    );
    assert_eq!(
        count_method(&log, "initialize"),
        5,
        "initial + crash-restart + two manual + crash-restart"
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_shutdown_timeout_force_kill() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, _log) = mock_server(
        "sleeper",
        dir.path(),
        &[("rs", "rust")],
        json!({"respond_shutdown": false}),
    );
    let manager = LspManager::new(vec![config], 50);
    let source = write_source(dir.path(), "a.rs");
    manager.open_document(&source).await.expect("started");
    let began = std::time::Instant::now();
    manager.shutdown_all().await;
    let elapsed = began.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "shutdown_all returned despite the hung server: {elapsed:?}"
    );
    assert!(
        !manager
            .server_status("sleeper")
            .is_some_and(|status| status.client_active),
        "the child was force-reaped after the shutdown timeout"
    );
}

#[tokio::test]
async fn test_lsp_one_server_start_failure_isolated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut broken, _broken_log) = mock_server(
        "broken",
        dir.path(),
        &[("py", "python")],
        json!({"silent": true}),
    );
    broken.startup_timeout = Duration::from_millis(150);
    let (healthy, _healthy_log) = mock_server("healthy", dir.path(), &[("rs", "rust")], json!({}));
    let manager = LspManager::new(vec![broken, healthy], 50);
    let python = write_source(dir.path(), "a.py");
    let rust = write_source(dir.path(), "a.rs");

    manager
        .open_document(&rust)
        .await
        .expect("the healthy server serves its route");
    let error = manager
        .open_document(&python)
        .await
        .expect_err("the broken server's start failure surfaces");
    assert!(error.to_string().contains("timed out"), "{error}");
    let began = std::time::Instant::now();
    let subsequent = manager
        .open_document(&python)
        .await
        .expect_err("the failed server fast-fails");
    assert!(
        began.elapsed() < Duration::from_millis(100),
        "no hang on the failed server's subsequent access: {:?}",
        began.elapsed()
    );
    assert!(subsequent.to_string().contains("timed out"), "{subsequent}");
    manager
        .open_document(&rust)
        .await
        .expect("the healthy server is undisturbed");
    assert_eq!(
        manager.server_status("broken").map(|status| status.state),
        Some(LspServerState::Failed)
    );
    assert_eq!(
        manager.server_status("healthy").map(|status| status.state),
        Some(LspServerState::Ready)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_uppercase_extension_config_routes() {
    // Review round #10: declared extensions normalize to the routing key at
    // every inlet (the config map and the route table build), so a config
    // carrying uppercase keys routes exactly the way `extension_of`'s
    // lowercase queries read — `component.TS` behaves like `component.ts`.
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_server("upper", dir.path(), &[("TS", "typescript")], json!({}));
    let manager = LspManager::new(vec![config], 50);
    assert!(
        manager.routes_file(std::path::Path::new("component.TS")),
        "the uppercase declared key routes the uppercase queried path"
    );
    assert!(
        manager.routes_file(std::path::Path::new("component.ts")),
        "the lowercase query hits the same route"
    );
    let source = write_source(dir.path(), "component.TS");
    let document = manager
        .open_document(&source)
        .await
        .expect("opens on the normalized route");
    assert_eq!(document.server, "upper");
    assert!(
        wait_for(|| read_log(&log).contains(&"textDocument/didOpen".to_owned())).await,
        "the uppercase path opened end to end: {:?}",
        read_log(&log)
    );
    manager.shutdown_all().await;
}

#[test]
fn test_duplicate_server_name_registers_once_with_diagnostic() {
    // Batch 4c2 (third-party review NL-5): a duplicate NAME used to push
    // `order` twice while slots/configs overwrote — `server_names()`
    // reported the same server twice. First registration wins, and the
    // conflict channel surfaces the ignore.
    let config = shadow_lsp::LspServerConfig::new(
        "rust-analyzer",
        vec!["rust-analyzer".to_owned()],
        vec![("rs".to_owned(), "rust".to_owned())],
    );
    let manager = shadow_lsp::LspManager::new(vec![config.clone(), config], 4);
    let names = manager.server_names();
    assert_eq!(names.len(), 1, "the name registers once: {names:?}");
    assert!(
        manager
            .conflict_warnings()
            .iter()
            .any(|line| line.contains("duplicate server name")),
        "the duplicate is diagnosed: {:?}",
        manager.conflict_warnings()
    );
}

#[test]
fn test_direct_constructor_strips_leading_dot() {
    // Batch 4c2 (third-party review NL-6): the config-parse layer strips
    // leading dots (contract 047); the direct constructor normalized to
    // lowercase only, so a `.RS` key never matched `extension_of`'s
    // dot-less query and the route died silently.
    let config = shadow_lsp::LspServerConfig::new(
        "rust-analyzer",
        vec!["rust-analyzer".to_owned()],
        vec![(".RS".to_owned(), "rust".to_owned())],
    );
    let manager = shadow_lsp::LspManager::new(vec![config], 4);
    assert!(
        manager.routes_file(std::path::Path::new("a.rs")),
        "the dotted key routes like its dot-less twin"
    );
}
