//! Integration test: all four hook command kinds execute for one event
//! (contract 013).

use std::io::{Read as _, Write as _};
use std::sync::Arc;

use shadow_hooks::{
    AgentHookRunner, Hook, HookCommand, HookContext, HookDecision, HookEvent, HookRegistry,
    HookRunner, HookSpec, HookStatus, HttpHook,
};

/// Spawns a mock HTTP server on an ephemeral port serving one `200 OK`.
fn spawn_http_server() -> (u16, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds ephemeral port");
    let port = listener.local_addr().expect("addr").port();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().take(1) {
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut buf = [0_u8; 4096];
            let _ = stream.read(&mut buf);
            let response = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (port, handle)
}

/// A subagent runner mock that records the spawn target.
#[derive(Debug)]
struct MockAgentRunner;

impl AgentHookRunner for MockAgentRunner {
    fn spawn(&self, name: &str, prompt: &str) -> Result<String, String> {
        assert_eq!(name, "sub");
        assert_eq!(prompt, "hi");
        Ok("sub-1".to_owned())
    }
}

/// A shell argv for a command, cross-platform.
fn shell_argv(command: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

#[test]
fn test_four_command_kinds_trigger_79() {
    test_four_command_kinds_trigger();
}

#[tokio::test]
async fn test_four_command_kinds_trigger() {
    let (port, server) = spawn_http_server();
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Command(shell_argv("echo command")),
    )));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Prompt(shell_argv("echo prompt")),
    )));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Http(HttpHook {
            url: format!("http://127.0.0.1:{port}/hook"),
            method: "POST".to_owned(),
            headers: Vec::new(),
            body: None,
        }),
    )));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Agent {
            name: "sub".to_owned(),
            prompt: "hi".to_owned(),
        },
    )));

    let runner = HookRunner::new(Arc::new(registry)).with_agent_runner(Arc::new(MockAgentRunner));
    let context = HookContext {
        cwd: std::env::temp_dir(),
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &context, None)
        .await
        .expect("all four hooks run");
    server.join().expect("http server finishes");

    assert_eq!(summary.decision, HookDecision::Continue);
    assert_eq!(
        summary.executions.len(),
        4,
        "all four command kinds execute"
    );
    for execution in &summary.executions {
        assert!(
            matches!(execution.status, HookStatus::Ran { .. }),
            "kind `{}` ran: {:?}",
            execution.kind,
            execution.status
        );
    }
    // The http hook reached the mock server and read its framed response.
    // Stdout is the response BODY only (contract 079): the status line is
    // transport metadata and must not prefix the announcement surface.
    let http_stdout = summary
        .executions
        .iter()
        .find(|e| e.kind == "http")
        .map(|e| match &e.status {
            HookStatus::Ran { stdout, .. } => stdout.as_str(),
            _ => "",
        })
        .unwrap_or_default();
    assert_eq!(
        http_stdout, "ok",
        "http stdout is exactly the response body"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_hook_run_output_capped() {
    // A hook that outgrows the 64 KiB cap still completes: the stream is
    // truncated with the marker while the drain runs to EOF, and the real
    // exit code 0 is preserved (contract 127 — truncation is not failure).
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Command(shell_argv(
            "awk 'BEGIN{for(i=0;i<100000;i++)print \"line \" i}'",
        )),
    )));
    let runner = HookRunner::new(Arc::new(registry));
    let context = HookContext {
        cwd: std::env::temp_dir(),
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &context, None)
        .await
        .expect("capped hook runs");
    let execution = &summary.executions[0];
    let HookStatus::Ran { exit_code, stdout } = &execution.status else {
        panic!("hook must complete, got {:?}", execution.status);
    };
    assert_eq!(
        *exit_code,
        Some(0),
        "truncation does not change the exit-code semantics"
    );
    assert!(
        stdout.len() <= 64 * 1024 + 128,
        "hook stdout must be capped: {} bytes",
        stdout.len()
    );
    assert!(
        stdout.contains("[output truncated at 64 KiB]"),
        "truncation marker must be stamped"
    );
}
