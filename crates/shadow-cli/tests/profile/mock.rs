//! The in-test OpenAI-compatible SSE gateway (contract 233): one
//! `/chat/completions` endpoint on an ephemeral loopback port. Requests
//! carrying a `task` tool declaration are PARENT requests and rotate through
//! the real-session workload shape (task spawn, ~64KB bash output, text
//! finish); every other request is a CHILD (subagent) request and finishes
//! with text immediately. The shape anchors the real session of
//! 2026-10-04 05:13 (4 turns / 149 tool calls / 111 task / 65KB single
//! events / 59 minutes). Deterministic — no randomness — and it dies with
//! the test process (no unbounded probe service).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Sse;
use axum::response::sse::Event;
use axum::routing::post;

/// The terminal usage frame: the provider adapter requires usage before the
/// finish frame (the same shape the pty e2e gateway serves).
const USAGE_FRAME: &str = r#"{"choices":[],"usage":{"prompt_cache_hit_tokens":1,"prompt_cache_miss_tokens":2,"completion_tokens":3}}"#;
/// The finish frame.
const FINISH_FRAME: &str = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;

/// The deterministic ~64KB pad stream (the real session's largest
/// tool_result payloads top out at 65KB — this matches that magnitude). The
/// arm WRITES it into the cwd instead of printing: the real session kept
/// appending its own transcripts and review docs inside the watched
/// directory, and that self-write storm is part of the workload shape.
pub fn big_output_command(request_index: usize) -> String {
    format!("yes 'profile-soak-pad-line-0123456789' | head -c 65536 > soak-pad-{request_index}.log")
}
/// The agent definition name the child-face fixture installs; a `task` call
/// naming a missing agent would error out and void the whole workload.
pub const SOAK_AGENT_NAME: &str = "soak-worker";

/// The running gateway: its loopback base URL and the request counters.
#[derive(Debug, Clone)]
pub struct MockGateway {
    pub base_url: String,
    pub hits: Arc<AtomicUsize>,
    /// Parent requests served a `task` tool call. The soak asserts this is
    /// non-zero so a classification regression can never silently serve the
    /// toy workload instead of the heavy one.
    pub task_serves: Arc<AtomicUsize>,
    /// The most recent request body (autopsy face for classification bugs).
    pub last_body: Arc<Mutex<String>>,
}

#[derive(Clone)]
struct GatewayState {
    hits: Arc<AtomicUsize>,
    task_serves: Arc<AtomicUsize>,
    parent_counter: Arc<AtomicUsize>,
    child_counter: Arc<AtomicUsize>,
    last_body: Arc<Mutex<String>>,
}

/// Binds the gateway on `127.0.0.1:0` and serves it on the tokio runtime.
///
/// # Errors
///
/// Returns the bind error when no loopback port is available.
pub async fn start() -> std::io::Result<MockGateway> {
    let hits = Arc::new(AtomicUsize::new(0));
    let task_serves = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/chat/completions", post(chat))
        .with_state(GatewayState {
            hits: Arc::clone(&hits),
            task_serves: Arc::clone(&task_serves),
            parent_counter: Arc::new(AtomicUsize::new(0)),
            child_counter: Arc::new(AtomicUsize::new(0)),
            last_body: Arc::new(Mutex::new(String::new())),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    // The gateway serves on a DEDICATED runtime thread: the driver faces
    // block the test runtime for whole minutes (sync pty pacing), and a
    // listener parked on that runtime would accept nothing while blocked —
    // the TUI would retry-loop against a dead port for the entire run.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("gateway runtime");
        runtime.block_on(async move {
            let _ = axum::serve(listener, app).await;
        });
    });
    Ok(MockGateway {
        base_url: format!("http://127.0.0.1:{port}"),
        hits,
        task_serves,
        last_body: Arc::new(Mutex::new(String::new())),
    })
}

/// The scripted handler: a body without `messages` is a 400; parents rotate
/// through the heavy script, children finish with text immediately.
async fn chat(
    State(state): State<GatewayState>,
    body: axum::body::Bytes,
) -> Result<
    Sse<futures::stream::Iter<std::vec::IntoIter<Result<Event, std::convert::Infallible>>>>,
    StatusCode,
> {
    let parsed: Result<serde_json::Value, _> = serde_json::from_slice(&body);
    let Ok(value) = parsed else {
        return Err(StatusCode::BAD_REQUEST);
    };
    if value
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .is_none()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if let Ok(mut last) = state.last_body.lock() {
        *last = value.to_string();
    }
    // Ordering-only counter; the script arms run off the per-face counters.
    let _request_index = state.hits.fetch_add(1, Ordering::SeqCst);
    let delta = if declares_task_tool(&value) {
        let parent_step = state.parent_counter.fetch_add(1, Ordering::SeqCst);
        match parent_step % 5 {
            0 | 3 => {
                state.task_serves.fetch_add(1, Ordering::SeqCst);
                task_frame(parent_step)
            }
            1 | 2 => bash_frame(parent_step),
            _ => text_frame(parent_step),
        }
    } else {
        // CHILD request: mirror the real review children (194 tool calls of
        // 30-66KB reads per child, ~1MB transcripts) at matching magnitude:
        // 19 x ~64KB tool rounds, then the report text.
        let child_step = state.child_counter.fetch_add(1, Ordering::SeqCst);
        if child_step % 20 == 19 {
            text_frame(child_step)
        } else {
            bash_frame(child_step)
        }
    };
    let frames = vec![
        Ok(Event::default().data(delta)),
        Ok(Event::default().data(USAGE_FRAME)),
        Ok(Event::default().data(FINISH_FRAME)),
    ];
    Ok(Sse::new(futures::stream::iter(frames)))
}

/// Parent classification: the request declares a `task` tool (children run
/// with the spawn tool stripped by the depth guard, so they classify child).
fn declares_task_tool(value: &serde_json::Value) -> bool {
    value
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool.get("function")
                    .and_then(|function| function.get("name"))
                    .and_then(serde_json::Value::as_str)
                    == Some("task")
                    || tool.get("name").and_then(serde_json::Value::as_str) == Some("task")
            })
        })
}

/// The text delta: scripted prose (parent finishing step or child report).
fn text_frame(request_index: usize) -> String {
    serde_json::json!({
        "choices": [{
            "delta": {
                "content": format!(
                    "profile-soak report {request_index}: module analysis prose for the timeline block."
                ),
            },
        }],
    })
    .to_string()
}

/// The ~64KB bash tool call (arguments ride as a JSON string — the wire
/// shape the pty e2e gateway pins). The pad lands in the watched cwd.
fn bash_frame(request_index: usize) -> String {
    tool_call_frame(
        request_index,
        "bash",
        &format!("{{\"command\":\"{}\"}}", big_output_command(request_index)),
    )
}

/// The `task` tool call: spawns a real subagent from the fixture definition.
fn task_frame(request_index: usize) -> String {
    tool_call_frame(
        request_index,
        "task",
        &format!(
            "{{\"agent\":\"{SOAK_AGENT_NAME}\",\"prompt\":\"inspect the workspace and report one short paragraph\"}}"
        ),
    )
}

fn tool_call_frame(request_index: usize, name: &str, arguments: &str) -> String {
    serde_json::json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": format!("call_{request_index}"),
                    "function": {
                        "name": name,
                        "arguments": arguments,
                    },
                }],
            },
        }],
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parent-classified body: declares the `task` tool.
    fn parent_body() -> String {
        serde_json::json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "type": "function", "function": { "name": "task" } }],
        })
        .to_string()
    }

    /// A child-classified body: no tools declaration.
    fn child_body() -> String {
        serde_json::json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }],
        })
        .to_string()
    }

    async fn post(
        client: &reqwest::Client,
        gateway: &MockGateway,
        body: &str,
    ) -> reqwest::Response {
        client
            .post(format!("{}/chat/completions", gateway.base_url))
            .header("content-type", "application/json")
            .body(body.to_owned())
            .send()
            .await
            .expect("post")
    }

    #[tokio::test]
    async fn test_mock_serves_text_turn() {
        let gateway = start().await.expect("gateway");
        let client = reqwest::Client::new();
        // A child runs 19 heavy tool rounds, then reports text.
        for step in 0..20 {
            let response = post(&client, &gateway, &child_body()).await;
            assert_eq!(response.status().as_u16(), 200);
            let body = response.text().await.expect("body");
            assert!(body.contains("data:"), "SSE framing: {body}");
            if step == 19 {
                assert!(
                    body.contains("profile-soak report"),
                    "the 20th child step reports text: {body}"
                );
                assert!(
                    !body.contains("tool_calls"),
                    "the finishing step carries no tool call: {body}"
                );
            } else {
                assert!(
                    body.contains("yes 'profile-soak-pad-line"),
                    "child step {step} does heavy tool work: {body}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_mock_rotates_tool_call_script() {
        let gateway = start().await.expect("gateway");
        let client = reqwest::Client::new();
        let mut bodies = Vec::new();
        for _ in 0..5 {
            let response = post(&client, &gateway, &parent_body()).await;
            assert_eq!(response.status().as_u16(), 200);
            bodies.push(response.text().await.expect("body"));
        }
        assert!(bodies[0].contains("\"task\""));
        assert!(bodies[0].contains(SOAK_AGENT_NAME));
        assert!(bodies[1].contains("\"bash\""));
        assert!(bodies[1].contains("yes 'profile-soak-pad-line"));
        assert!(bodies[2].contains("\"bash\""));
        assert!(bodies[3].contains("\"task\""));
        assert!(
            !bodies[4].contains("tool_calls"),
            "the fifth parent step finishes with text: {}",
            bodies[4]
        );
        assert_eq!(gateway.hits.load(Ordering::SeqCst), 5);
        assert_eq!(gateway.task_serves.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn test_mock_rejects_malformed_request() {
        let gateway = start().await.expect("gateway");
        let client = reqwest::Client::new();
        let empty = post(&client, &gateway, "{}").await;
        assert_eq!(empty.status().as_u16(), 400);
        let garbage = post(&client, &gateway, "not json").await;
        assert_eq!(garbage.status().as_u16(), 400);
    }

    #[tokio::test]
    async fn test_mock_binds_ephemeral_loopback() {
        let gateway = start().await.expect("gateway");
        assert!(
            gateway.base_url.starts_with("http://127.0.0.1:"),
            "loopback bind: {}",
            gateway.base_url
        );
        let port = gateway
            .base_url
            .rsplit(':')
            .next()
            .and_then(|port| port.parse::<u16>().ok())
            .expect("the OS-assigned port");
        assert!(port > 0);
    }
}
