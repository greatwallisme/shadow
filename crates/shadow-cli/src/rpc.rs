//! Programmatic JSON-RPC 2.0 over stdio (contract 009): `shadow rpc`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use shadow_core::agent::AgentLoop;
use shadow_core::tooling::builtin_registry;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::out;

/// Serves JSON-RPC 2.0 requests line-by-line from stdin until EOF.
#[allow(
    clippy::too_many_lines,
    reason = "one-shot assembly + request loop: provider, limits, memory wiring and the exit drain read as one linear script; splitting it would hide the ordering constraints (limits before prompt, drain after the loop)"
)]
pub async fn run(no_approve: bool) -> ExitCode {
    // Contract 184 F5 (revision): the single shared precheck — config load
    // and hook section both validated before any provider construction.
    let config = match crate::run::precheck_hooks() {
        Ok(config) => Some(config),
        Err(e) => {
            crate::err_out(&e);
            return ExitCode::from(2);
        }
    };
    let provider = match crate::run::build_provider(None, config.as_ref()) {
        Ok(provider) => provider,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let mut registry = builtin_registry();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let rules = match crate::load_rules(&cwd, config.as_ref()) {
        Ok(rules) => rules,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // Contract 164: custom agent definitions bridge into `task` spawn specs
    // before the runtime is wired (same assembly-time discovery as `run`).
    let (custom_specs, agent_warnings) = crate::run::discover_agent_specs(
        &cwd,
        crate::run::global_agents_dir(),
        config
            .as_ref()
            .is_some_and(shadow_config::Config::project_trusted),
    );
    crate::run::report_agent_spec_warnings(&agent_warnings);
    // Same permission gate and sandbox routing as `run` (contract 032: one
    // shared pipeline): the shared factory in `run` assembles the context
    // so this entry point cannot drift from `run`. Sandbox init failure
    // surfaces explicitly.
    let sandbox = match crate::sandbox_gate(config.as_ref()).await {
        Ok(sandbox) => sandbox,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    // Contract-156 resolution rides at the entry point (same failure
    // semantics as `run`): a web-search config error fails the session.
    let web_search = match crate::run::resolve_web_search(config.as_ref()) {
        Ok(target) => target,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // `[tools] exec_timeout_secs` (2026-09-01 CC parity): resolved at the
    // entry (same failure semantics as `run` — a mistyped value fails the
    // session, 139 discipline).
    if let Err(e) = shadow_config::resolve_tool_limits(config.as_ref()) {
        crate::err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    let accepts_images =
        match crate::run::resolve_accepts_images(provider.capability(), config.as_ref()) {
            Ok(flag) => flag,
            Err(e) => {
                crate::err_out(format!("shadow: {e}"));
                return ExitCode::from(2);
            }
        };
    let context = crate::run::gated_context(
        cwd.clone(),
        no_approve,
        mode,
        rules,
        sandbox,
        config.as_ref(),
        web_search,
        accepts_images,
    );
    // Contract-156 registration rides the resolved context (same order as
    // `run` / interactive): web_search enters the table only with a
    // resolved provider credential.
    shadow_core::tooling::register_web_tools(&mut registry, context.web_search.is_some());
    // Contract 161: declared MCP servers connect here (same order and
    // degradation semantics as `run` / interactive). The reports ride the
    // `mcp.servers` rpc method (contract 183).
    let (mcp_reports, _mcp_failed) =
        crate::run::wire_mcp_into_registry(&registry, config.as_ref()).await;
    // Contract 164: user Lua tool scripts register last (the double-gated
    // experimental channel), same failure semantics as `run` / interactive.
    let flags = match crate::run::flag_state_from(config.as_ref()) {
        Ok(flags) => flags,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    if let Err(e) =
        crate::run::wire_lua_into_registry(&mut registry, &flags, config.as_ref(), &cwd).await
    {
        crate::err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    let registry = Arc::new(registry);
    let limits = match shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    ) {
        Ok(limits) => limits,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let boundary = crate::run::child_boundary_from(&limits);
    // Contract 188: the subagent gate/depth resolve with the same
    // fail-startup discipline as every other limit — a mistyped key never
    // silently falls back.
    let agents = match shadow_config::resolve_agent_settings(config.as_ref()) {
        Ok(agents) => agents,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let (mut agent, wired_context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
        Arc::clone(&provider),
        Arc::clone(&registry),
        &Arc::new(context),
        boundary,
        custom_specs,
        agents,
    );
    agent = crate::run::apply_session_limits(agent, &limits);
    // Contract 163: the lifecycle-hook channel rides the shared assembly;
    // the wired context feeds the agent-hook bridge (163 review fix F2).
    if let Err(e) = crate::run::apply_hooks(&mut agent, &wired_context, config.as_ref()) {
        crate::err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    // Contract 160 (same memory wiring as `run` / interactive): the store and
    // typed settings resolve once, the index layer rides the composed prompt,
    // and the recaller observes every successful `agent.run` turn.
    let (memory_store, memory_settings, _) =
        match crate::run::apply_memory_instructions(&mut agent, config.as_ref()) {
            Ok(triple) => triple,
            Err(e) => {
                crate::err_out(format!("shadow: {e}"));
                return ExitCode::from(2);
            }
        };
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        shadow_core::memory::MemoryRecaller::new(
            store, settings, provider, &agent, registry, boundary,
        )
    });

    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    // Lines read during an in-flight run (non-cancel requests) are deferred and
    // processed after the run completes, so no request is lost (contract 048).
    let mut deferred: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    loop {
        let line = match deferred.pop_front() {
            Some(pending) => Some(pending),
            None => match lines.next_line().await {
                Ok(Some(line)) => Some(line),
                _ => None,
            },
        };
        let Some(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        // A JSON-RPC batch (top-level array) is processed element-by-element;
        // a notification (no `id`) is processed but never answered — both per
        // the JSON-RPC 2.0 spec (contract 052).
        let response = if line.trim_start().starts_with('[') {
            handle_batch(&mut agent, &line, recaller.as_ref(), &mcp_reports).await
        } else {
            process_single(
                &mut agent,
                &mut lines,
                &mut deferred,
                &line,
                recaller.as_ref(),
                &mcp_reports,
            )
            .await
        };
        if let Some(response) = response {
            out(response);
        }
    }
    // Contract 160 exit arm (rpc): stdin EOF is the session end — drain
    // in-flight extractions under the configured deadline (surfacing the
    // gate-denial diagnostics), then run the opt-in dream consolidation on
    // the blocking pool. Both ride after the response loop, so no request
    // ever waits on memory bookkeeping.
    if let Some(recaller) = &recaller {
        let denials = recaller.drain(Some(&agent)).await;
        crate::run::report_extraction_denials(&denials);
        if recaller.settings().auto_dream_on_exit {
            // The rpc mode owns no session store (contract 065 exemption):
            // the exit dream reports on stderr only — zero persistence.
            crate::run::run_exit_dream(recaller, Some(&agent), None).await;
        }
    }
    ExitCode::SUCCESS
}

/// Processes one single JSON-RPC request line, returning its response string
/// or `None` when it is a notification (no `id`), which JSON-RPC 2.0 says must
/// not be answered (contract 052).
async fn process_single<R>(
    agent: &mut AgentLoop,
    lines: &mut tokio::io::Lines<tokio::io::BufReader<R>>,
    deferred: &mut std::collections::VecDeque<String>,
    line: &str,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    mcp_reports: &[shadow_mcp::McpServerReport],
) -> Option<String>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let notification = serde_json::from_str::<Value>(line)
        .ok()
        .is_some_and(|value| value.get("id").is_none());
    if notification {
        if method_of(line) == "agent.run" {
            handle_run_cancellable(agent, lines, deferred, line, recaller, mcp_reports).await;
        } else {
            handle(agent, line, recaller, mcp_reports).await;
        }
        return None;
    }
    Some(if method_of(line) == "agent.run" {
        handle_run_cancellable(agent, lines, deferred, line, recaller, mcp_reports).await
    } else {
        handle(agent, line, recaller, mcp_reports).await
    })
}

/// Handles a JSON-RPC batch request (a top-level array): each element is
/// processed and answered with an element-level response array; notifications
/// inside the batch emit no entry. A malformed batch yields a single parse
/// error response. Returns `None` when every element is a notification.
async fn handle_batch(
    agent: &mut AgentLoop,
    line: &str,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    mcp_reports: &[shadow_mcp::McpServerReport],
) -> Option<String> {
    let elements: Result<Vec<Value>, _> = serde_json::from_str(line);
    let Ok(elements) = elements else {
        return Some(
            json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": "parse error" }
            })
            .to_string(),
        );
    };
    let mut responses = Vec::new();
    for element in elements {
        let element_line = element.to_string();
        if element.get("id").is_none() {
            // A notification within the batch is processed but not answered.
            let _ = handle(agent, &element_line, recaller, mcp_reports).await;
            continue;
        }
        responses.push(
            serde_json::from_str::<Value>(
                &handle(agent, &element_line, recaller, mcp_reports).await,
            )
            .unwrap_or(Value::Null),
        );
    }
    if responses.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&responses).expect("batch serializes"))
    }
}

/// The JSON-RPC `method` of a request line, or empty when it is not a
/// well-formed request.
fn method_of(line: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return String::new();
    };
    value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_default()
}

/// Handles an `agent.run` request so a subsequent `agent.cancel` line
/// interrupts the in-flight turn (contract 048): the run future is polled
/// concurrently with the input reader, and a cancel line flips the loop's
/// cancellation signal so the turn aborts at its next checkpoint and returns
/// the protocol's `interrupted` result.
async fn handle_run_cancellable<R>(
    agent: &mut AgentLoop,
    lines: &mut tokio::io::Lines<tokio::io::BufReader<R>>,
    deferred: &mut std::collections::VecDeque<String>,
    line: &str,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    _mcp_reports: &[shadow_mcp::McpServerReport],
) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    let id = serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value.get("id").cloned());
    if agent.is_cancelled() {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "ok": true, "events": [interrupt_event()] },
        })
        .to_string();
    }
    let cancel = agent.cancel_signal();
    let mut run = Box::pin(agent.run_turn());
    loop {
        tokio::select! {
            result = &mut run => {
                // The future completed: dropping it releases the mutable
                // borrow so the recaller can observe the agent (same pattern
                // as the interactive loop's completion arm).
                drop(run);
                return match result {
                    Ok(mut events) => {
                        // Contract 160: a successful turn feeds the
                        // auto-memory observer (fire-and-forget).
                        if let Some(recaller) = recaller {
                            recaller.observe(agent, &events).await;
                        }
                        // Contract 160 second revision: the cancellable
                        // single-request run is the SDK MAIN path — it
                        // consumes a parked prefetch exactly like the batch
                        // face (review finding 2: before this, the parked
                        // slot survived the whole single-request session and
                        // a later unrelated batch run consumed the stale
                        // selection).
                        consume_parked_recall_into(recaller, agent, &mut events).await;
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true, "events": events } }).to_string()
                    }
                    Err(shadow_core::agent::LoopError::Cancelled) => json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": false, "interrupted": true } }).to_string(),
                    Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } }).to_string(),
                };
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(pending)) if pending.trim().is_empty() => {}
                    Ok(Some(pending)) if method_of(&pending) == "agent.cancel" => {
                        cancel.store(true, Ordering::SeqCst);
                    }
                    Ok(Some(pending)) => deferred.push_back(pending),
                    _ => {
                        return json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": false, "interrupted": true } }).to_string();
                    }
                }
            }
        }
    }
}

/// Handles one request line, always producing a well-formed JSON-RPC response.
#[allow(
    clippy::too_many_lines,
    reason = "one match arm per RPC method; the F3 compaction anchor wiring lives beside the arm it serves"
)]
async fn handle(
    agent: &mut AgentLoop,
    line: &str,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    mcp_reports: &[shadow_mcp::McpServerReport],
) -> String {
    let parsed: Result<Value, serde_json::Error> = serde_json::from_str(line);
    let (id, method, params) = match parsed {
        Ok(value) => (
            value.get("id").cloned(),
            value
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            value.get("params").cloned().unwrap_or(Value::Null),
        ),
        Err(_) => (None, String::new(), Value::Null),
    };

    if method.is_empty() {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32700, "message": "parse error" }
        })
        .to_string();
    }

    let outcome: Result<Value, String> = match method.as_str() {
        "ping" => Ok(json!({ "ok": true })),
        "agent.inject" => {
            let message = params.get("message").and_then(Value::as_str).unwrap_or("");
            if agent.is_cancelled() {
                // Protocol (docs/protocol/protocol.md): inject after cancel is
                // rejected until reset — the same semantics the SDK harness
                // implements, so both transports of the shared wire contract
                // behave identically.
                Err("cannot inject after cancel; call reset first".to_owned())
            } else {
                let injected = agent.inject(message).map(|()| json!({ "ok": true }));
                // Contract 160 revision: the recall prefetch rides every
                // VALIDATED inject on the rpc transport — the park happens
                // only after `agent.inject` accepted the payload, so a
                // rejected inject (empty message, post-cancel) leaves no
                // parked handle for an unrelated later run to consume
                // (review finding 6, park-timing fix).
                if injected.is_ok()
                    && let Some(recaller) = recaller
                {
                    recaller.park_recall_prefetch(agent, message);
                }
                injected.map_err(|e| e.to_string())
            }
        }
        "agent.run" => {
            if agent.is_cancelled() {
                // A pre-cancelled run must not drive the provider: return the
                // interrupt marker per the protocol, not a -32000 error.
                Ok(json!({
                    "ok": true,
                    "events": [interrupt_event()],
                }))
            } else {
                match agent.run_turn().await {
                    Ok(mut events) => {
                        // Contract 160: a successful turn feeds the
                        // auto-memory observer (fire-and-forget).
                        if let Some(recaller) = recaller {
                            recaller.observe(agent, &events).await;
                        }
                        // Contract 160 revision (+ second revision): consume
                        // a prefetch that `agent.inject` started (zero-wait
                        // — an unsettled selector is dropped).
                        consume_parked_recall_into(recaller, agent, &mut events).await;
                        // Contract 184 F4 revision (exit reap): rpc owns no
                        // session store, so reaped background failures ride
                        // THIS response's event face — the last stream a
                        // client sees before the process may exit.
                        agent.reap_background_hook_failures();
                        let mut reaped: Vec<shadow_protocol::Event> = agent
                            .take_pending_hook_failures()
                            .into_iter()
                            .enumerate()
                            .map(|(index, kind)| shadow_protocol::Event {
                                seq: events.last().map_or(1, |e| e.seq + 1) + index as u64,
                                ts: shadow_core::agent::session_clock().now(),
                                turn_id: events
                                    .last()
                                    .map(|event| event.turn_id.clone())
                                    .unwrap_or_default(),
                                kind,
                                origin: None,
                            })
                            .collect();
                        events.append(&mut reaped);
                        Ok(json!({ "ok": true, "events": events }))
                    }
                    Err(shadow_core::agent::LoopError::Cancelled) => {
                        Ok(json!({ "ok": false, "interrupted": true }))
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
        }
        "agent.cancel" => {
            agent.cancel();
            Ok(json!({ "ok": true }))
        }
        "agent.reset" => {
            agent.reset();
            // A reset draws the line under the PREVIOUS conversation: a
            // prefetch parked for a pre-reset prompt must never be consumed
            // by a post-reset run (review finding 9 — a stale selection
            // would inject recall for a prompt that no longer exists).
            // Dropping the handle detaches the selector task (zero-wait
            // discipline — the result is discarded either way).
            if let Some(recaller) = recaller {
                let _ = recaller.take_parked_recall_prefetch();
            }
            Ok(json!({ "ok": true }))
        }
        // The rpc mode owns no session store (request-stream driven, the
        // documented exemption from prompt-persistence symmetry, contract
        // 065), so `/compact` here runs the compaction round without session
        // fork or event persistence — the conversation compacts in memory
        // (contract 066).
        "agent.compact" => {
            // The compaction round shares the loop's RESOLVED window — the
            // same single source the manager was built from (shadow-144).
            let compactor =
                shadow_core::compaction::Compactor::truncating_with_window(agent.context_window());
            match agent
                .compact_session(
                    &compactor,
                    &shadow_core::compaction::FileState::default(),
                    None,
                    None,
                )
                .await
            {
                Ok(events) => {
                    // Contract 184 F3: the manual compaction face dispatches
                    // hooks too — the Compaction events run through the same
                    // emit anchor the auto path uses, so a `post_compact`
                    // hook fires here exactly as it does on the automatic
                    // rounds.
                    let mut wired = Vec::with_capacity(events.len());
                    agent.emit_events_through_anchor(&mut wired, events).await;
                    Ok(json!({ "ok": true, "events": wired }))
                }
                Err(e) => Err(e.to_string()),
            }
        }
        // Contract 183: the MCP presentation increment over rpc — the same
        // reports the interactive `/mcp` panel shows, as JSON. Static
        // startup data: servers connect once at wiring, so the snapshot is
        // taken there and carried through.
        "mcp.servers" => Ok(json!({ "servers": mcp_reports })),
        other => Err(format!("unknown method: {other}")),
    };

    match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": message }
        })
        .to_string(),
    }
}

/// Consumes a parked recall prefetch into the turn's event list (contract
/// 160 revision + second revision): take the parked handle → collect
/// (zero-wait — an unsettled selector is dropped) → inject the payload →
/// push the `MemoryRecallInjected` event ONLY when the inject accepted the
/// body. The push gate matches the run/interactive transports (a rejected
/// inject leaves zero event behind — review finding 12); the helper is
/// shared by the batch-reachable `handle` run arm and the cancellable
/// single-request run arm so the SDK main path consumes exactly like the
/// batch face (review finding 2).
async fn consume_parked_recall_into(
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    agent: &mut AgentLoop,
    events: &mut Vec<shadow_protocol::Event>,
) {
    let Some(recaller) = recaller else {
        return;
    };
    if let Some(prefetch) = recaller.take_parked_recall_prefetch()
        && let Some(injection) = recaller.collect_recall_prefetch(agent, prefetch).await
    {
        if agent.inject_memory_recall(&injection.body).is_err() {
            return;
        }
        events.push(shadow_protocol::Event {
            seq: events.last().map_or(1, |e| e.seq + 1),
            ts: shadow_core::agent::session_clock().now(),
            turn_id: events
                .last()
                .map(|event| event.turn_id.clone())
                .unwrap_or_default(),
            kind: shadow_protocol::EventKind::MemoryRecallInjected {
                topics: injection.stems,
                content: injection.body,
            },
            origin: None,
        });
    }
}

/// The interrupt-marker event reported for a run after cancel (protocol.md).
fn interrupt_event() -> Value {
    json!({
        "turn_id": "interrupt",
        "kind": "error",
        "error": { "kind": "interrupted", "message": "turn cancelled by user" },
    })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::{handle, handle_batch, handle_run_cancellable, process_single};
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::tooling::builtin_registry;
    use shadow_core::tools::ToolContext;
    use shadow_provider::Provider;

    fn agent() -> AgentLoop {
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("rpc", Vec::new()));
        AgentLoop::new(provider, registry, context)
    }

    /// A throwaway memory store under the system temp dir, removed by the
    /// caller when the test ends (the rpc-side tests need a recaller only
    /// for wiring; the store stays empty).
    fn memory_store_fixture(tag: &str) -> (shadow_memory::MemoryStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("shadow-rpc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp project dir");
        let store = shadow_memory::MemoryStore::open(&dir).expect("store opens");
        (store, dir)
    }

    #[test]
    fn test_invalid_rpc_payload() {
        // Malformed JSON yields an error response, not a crash.
        let mut agent = agent();
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(handle(&mut agent, "{not json}", None, &[]));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["error"]["code"], -32700);
    }

    #[test]
    fn test_rpc_ping() {
        let mut agent = agent();
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(handle(
                &mut agent,
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
                None,
                &[],
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["id"], 1);
        assert_eq!(value["result"]["ok"], true);
    }

    #[test]
    fn test_rpc_unknown_method() {
        let mut agent = agent();
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(handle(
                &mut agent,
                r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#,
                None,
                &[],
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["error"]["code"], -32000);
    }

    #[tokio::test]
    async fn test_rpc_post_cancel_semantics_match_protocol() {
        // After agent.cancel: run returns the interrupt marker without
        // driving the provider, and inject is rejected until reset
        // (protocol.md / cases.jsonl `inject-after-cancel-rejected`).
        let mut agent = agent();
        let cancel = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.cancel"}"#,
            None,
            &[],
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&cancel).expect("cancel response is JSON");
        assert_eq!(value["result"]["ok"], true);
        let run = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
            None,
            &[],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&run).expect("run response is JSON");
        assert_eq!(
            value["result"]["ok"], true,
            "a pre-cancelled run is ok:true with the interrupt marker: {value}"
        );
        assert_eq!(value["result"]["events"][0]["error"]["kind"], "interrupted");
        let inject = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":3,"method":"agent.inject","params":{"message":"hi"}}"#,
            None,
            &[],
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&inject).expect("inject response is JSON");
        assert_eq!(
            value["error"]["code"], -32000,
            "inject after cancel is rejected: {value}"
        );
        assert!(
            value["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("cannot inject after cancel")),
            "names the protocol message: {value}"
        );
        let reset = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":4,"method":"agent.reset"}"#,
            None,
            &[],
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&reset).expect("reset response is JSON");
        assert_eq!(value["result"]["ok"], true);
    }

    #[tokio::test]
    async fn test_rpc_cancel_interrupts_inflight_run() {
        // A slow provider run is interrupted by a cancel line read
        // concurrently: the run returns the protocol's `interrupted` result
        // instead of waiting for the provider delay (contract 048).
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let provider: Arc<dyn Provider> = Arc::new(
            ScriptedProvider::new(
                "rpc",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "done".to_owned(),
                }]],
            )
            .with_delay(Duration::from_secs(1)),
        );
        let mut agent = AgentLoop::new(provider, registry, context);
        let input = format!(
            "{}\n{}\n",
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"agent.run"}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"agent.cancel"})
        );
        let mut lines = BufReader::new(std::io::Cursor::new(input.into_bytes())).lines();
        let mut deferred = VecDeque::new();
        let started = std::time::Instant::now();
        let response = handle_run_cancellable(
            &mut agent,
            &mut lines,
            &mut deferred,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
            None,
            &[],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["result"]["ok"], false, "run interrupted: {value}");
        assert_eq!(value["result"]["interrupted"], true);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "run returns promptly instead of after the provider delay completes"
        );
    }

    #[tokio::test]
    async fn test_rpc_notification_no_response() {
        // A JSON-RPC 2.0 notification (no `id`) must not be answered: the
        // server processes it and writes no response line (contract 052).
        let mut agent = agent();
        let mut lines = BufReader::new(std::io::Cursor::new(Vec::new())).lines();
        let mut deferred = VecDeque::new();
        let response = process_single(
            &mut agent,
            &mut lines,
            &mut deferred,
            r#"{"jsonrpc":"2.0","method":"ping"}"#,
            None,
            &[],
        )
        .await;
        assert!(
            response.is_none(),
            "a notification produces no response: {response:?}"
        );
    }

    #[tokio::test]
    async fn test_rpc_batch_processed_per_element() {
        // A batch request (top-level array) is processed element-by-element
        // and answered with an element-level response array — not a -32700
        // parse error (contract 052).
        let mut agent = agent();
        let response = handle_batch(
            &mut agent,
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"nope"}]"#,
            None,
            &[],
        )
        .await
        .expect("batch produces a response array");
        let value: serde_json::Value =
            serde_json::from_str(&response).expect("batch response is JSON");
        assert!(
            value.is_array(),
            "a batch is answered with an array: {value}"
        );
        assert_eq!(value.as_array().expect("array").len(), 2);
        assert_eq!(value[0]["id"], 1);
        assert_eq!(value[0]["result"]["ok"], true);
        assert_eq!(value[1]["id"], 2);
        assert_eq!(value[1]["error"]["code"], -32000);
    }

    #[tokio::test]
    async fn test_rpc_park_only_after_inject_validation() {
        // Contract 160 revision (review fix): a REJECTED inject (empty
        // message) must not park a recall prefetch — no parked handle may
        // survive to be consumed by an unrelated later run.
        let mut agent = agent();
        let (store, dir) = memory_store_fixture("rpc-park-timing");
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("rpc-recall", Vec::new()));
        let registry = Arc::new(builtin_registry());
        let recaller = shadow_core::memory::MemoryRecaller::new(
            store,
            shadow_config::MemorySettings {
                auto_extract: false,
                extract_every_n_turns: 1,
                extract_max_turns: 5,
                extract_drain_timeout_secs: 60,
                auto_dream_on_exit: false,
                dream_max_turns: 30,
                dream_timeout_secs: 120,
                enabled: true,
            },
            Arc::clone(&provider),
            &agent,
            registry,
            shadow_core::subagent::ChildBoundary::default(),
        );
        // An empty message: inject rejects it; the park must not happen.
        let response = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":""}}"#,
            Some(&recaller),
            &[],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&response).expect("JSON");
        assert!(
            value["error"].is_object(),
            "the empty inject is rejected: {value}"
        );
        assert!(
            recaller.take_parked_recall_prefetch().is_none(),
            "a rejected inject leaves NO parked prefetch"
        );
        // A validated inject may park (an empty store yields None, but the
        // path itself must run without error).
        let response = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.inject","params":{"message":"hello world"}}"#,
            Some(&recaller), &[])
        .await;
        let value: serde_json::Value = serde_json::from_str(&response).expect("JSON");
        assert_eq!(value["result"]["ok"], true, "the valid inject passes");
        assert!(
            recaller.take_parked_recall_prefetch().is_none(),
            "an empty store starts no prefetch (topic gate)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_rpc_run_paths_consume_parked_or_clear_on_reset() {
        // Contract 160 second revision (findings 2/9/12): the cancellable
        // single-request run — the SDK MAIN path — consumes the parked
        // prefetch exactly like the batch face: a settled selector's payload
        // is injected and its MemoryRecallInjected event rides the run
        // response; agent.reset clears the parked slot so a pre-reset
        // selection never leaks into a post-reset run.
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "rpc-recall",
            vec![
                // Response slot 0: the recall SELECTOR's reply (the seeded
                // stem — the test yields after the inject so the spawned
                // selector claims this slot before the main run).
                vec![shadow_provider::ProviderChunk::Text {
                    text: "user-role".to_owned(),
                }],
                // Response slot 1: the main run's answer.
                vec![shadow_provider::ProviderChunk::Text {
                    text: "answer".to_owned(),
                }],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(Arc::clone(&provider), Arc::clone(&registry), context);
        let (store, dir) = memory_store_fixture("rpc-park-consume");
        store
            .append(&shadow_memory::MemoryEntry {
                name: "user-role".to_owned(),
                description: "who the user is".to_owned(),
                kind: shadow_memory::MemoryType::User,
                body: "data scientist".to_owned(),
            })
            .expect("append");
        let recaller = shadow_core::memory::MemoryRecaller::new(
            store,
            shadow_config::MemorySettings {
                auto_extract: false,
                extract_every_n_turns: 1,
                extract_max_turns: 5,
                extract_drain_timeout_secs: 60,
                auto_dream_on_exit: false,
                dream_max_turns: 30,
                dream_timeout_secs: 120,
                enabled: true,
            },
            Arc::clone(&provider),
            &agent,
            registry,
            shadow_core::subagent::ChildBoundary::default(),
        );
        // A validated inject parks a prefetch (multi-word message, one
        // seeded topic).
        let injected = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":"what role does the user have"}}"#,
            Some(&recaller), &[])
        .await;
        assert!(
            injected.contains("\"ok\":true"),
            "the validated inject parks: {injected}"
        );
        // Sleep so the spawned selector task claims response slot 0 (the
        // stem) before the run's own request — deterministic settlement.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // The run stream must never EOF while the run is in flight: an
        // end-of-input would take the cancellable loop's interrupt arm.
        // A duplex whose writer stays alive blocks `next_line` instead.
        let (_writer, reader) = tokio::io::duplex(64);
        let mut lines = tokio::io::BufReader::new(reader).lines();
        let mut deferred = std::collections::VecDeque::new();
        let response = handle_run_cancellable(
            &mut agent,
            &mut lines,
            &mut deferred,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
            Some(&recaller),
            &[],
        )
        .await;
        assert!(
            response.contains("\"ok\":true"),
            "the cancellable run succeeds: {response}"
        );
        assert!(
            response.contains("recalled memory"),
            "the settled recall payload was injected and its event rides the \
             run response (finding 2: the single-request path consumes): {response}"
        );
        assert!(
            recaller.take_parked_recall_prefetch().is_none(),
            "the cancellable run consumed the parked slot (no stale handle \
             survives for an unrelated later run)"
        );
        // A second inject parks again; cancel + reset MUST clear the slot
        // (finding 9: a pre-reset selection must never be consumed by a
        // post-reset run).
        let _ = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":3,"method":"agent.inject","params":{"message":"what else does the user do"}}"#,
            Some(&recaller), &[])
        .await;
        let _ = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":4,"method":"agent.cancel"}"#,
            Some(&recaller),
            &[],
        )
        .await;
        let _ = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":5,"method":"agent.reset"}"#,
            Some(&recaller),
            &[],
        )
        .await;
        assert!(
            recaller.take_parked_recall_prefetch().is_none(),
            "agent.reset clears the parked slot"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rpc_mcp_servers_increment() {
        // Contract 183: the `mcp.servers` method exposes the wiring reports
        // as JSON — name, transport, trust and the post-guard tool list.
        let reports = vec![shadow_mcp::McpServerReport {
            name: "docs-rs".to_owned(),
            transport: "stdio",
            trusted: false,
            tools: vec!["a".to_owned(), "b".to_owned()],
        }];
        let mut agent = agent();
        let response = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(handle(
                &mut agent,
                r#"{"jsonrpc":"2.0","id":9,"method":"mcp.servers"}"#,
                None,
                &reports,
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        let servers = value
            .pointer("/result/servers")
            .and_then(|v| v.as_array())
            .expect("servers array present");
        assert_eq!(servers.len(), 1, "{value}");
        let server = &servers[0];
        assert_eq!(server["name"], "docs-rs");
        assert_eq!(server["transport"], "stdio");
        assert_eq!(server["trusted"], false);
        assert_eq!(server["tools"].as_array().map(Vec::len), Some(2));
        assert_eq!(server["tools"][0], "a");
    }
}
