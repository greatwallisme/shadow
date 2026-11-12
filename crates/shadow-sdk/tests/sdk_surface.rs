//! The frozen SDK pub-surface structural guard (contract 034; SD-7).
//!
//! Every embedder-facing pub item of the crate is pinned here — types by
//! their full `type_name` path, functions by path references AND signatures
//! — so a rename, removal, module move or SIGNATURE change breaks this guard,
//! and the `Surface::Sdk` ledger must carry the v1 frozen baseline plus the
//! v2/v3/v4/v5/v6 registered changes. A pub-surface change without a matching ledger
//! entry is a silent contract violation by construction (the honest scope:
//! renames, removals, moves and signature changes are caught mechanically;
//! additions are covered by the review discipline that pairs every surface
//! change with this file's list). The v2 signature semantics (`handle_rpc`
//! returning `Option<String>`) are behaviorally pinned by
//! `test_handle_rpc_notification_not_answered` and the suite runner's
//! `Option` handler in `tests/sdk.rs`; the 2026-09-28 review (F-5) added the
//! signature pins after the guard was shown to pass a signature-only change
//! green.

use shadow_core::agent::AgentLoop;
use shadow_core::toolkit::{ToolContext, ToolRegistry};
use shadow_sdk::{
    AgentHarness, ConformanceCase, ConformanceSuite, ExpectedOutcome, RpcClient, RpcClientError,
    SdkError, SuiteReport, default_suite, handle_rpc, serve,
};

/// Signature-only pins (the 2026-09-28 review F-5 fix): `let _ = fn` pins
/// name resolution only, so the exact v2-class change this campaign
/// registered compiled green. Each async face is pinned through a wrapper
/// whose return type NAMES the future's `Output`; each sync face through a
/// fn-pointer type assertion. Any parameter or return-type change is now a
/// compile error — spec 034's 「增删改 pub 项即守卫红」 enforcement.
#[expect(
    dead_code,
    reason = "signature-only pins: the wrapper bodies are the compile-time enforcement, never called"
)]
mod signature_pins {
    use super::*;
    use std::sync::Arc;

    pub fn pin_handle_rpc<'a>(
        harness: &'a mut AgentHarness,
        line: &'a str,
    ) -> impl Future<Output = Option<String>> + 'a {
        handle_rpc(harness, line)
    }

    pub fn pin_serve<R: tokio::io::AsyncBufRead + Unpin>(
        harness: std::sync::Arc<tokio::sync::Mutex<AgentHarness>>,
        reader: R,
        sink: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
    ) -> impl Future<Output = std::io::Result<()>> {
        serve(harness, reader, sink)
    }

    pub fn pin_start(
        harness: &mut AgentHarness,
    ) -> impl Future<Output = Result<Vec<shadow_protocol::Event>, SdkError>> + '_ {
        harness.start()
    }

    pub fn pin_compact(
        harness: &mut AgentHarness,
    ) -> impl Future<Output = Result<Vec<shadow_protocol::Event>, SdkError>> + '_ {
        harness.compact()
    }

    pub fn pin_request<'a>(
        client: &'a mut RpcClient,
        method: &'a str,
        params: serde_json::Value,
    ) -> impl Future<Output = Result<serde_json::Value, RpcClientError>> + 'a {
        client.request(method, params)
    }

    pub fn pin_request_batch<'a>(
        client: &'a mut RpcClient,
        batch: &'a [(&'a str, serde_json::Value)],
    ) -> impl Future<Output = Result<Vec<Result<serde_json::Value, RpcClientError>>, RpcClientError>> + 'a
    {
        client.request_batch(batch)
    }

    pub fn pin_close(client: RpcClient) -> impl Future<Output = Result<(), RpcClientError>> {
        client.close()
    }

    /// The v2-registered `ConformanceSuite::run` face (sdk N-4, 批4c1): the
    /// spec 034 ledger names this signature explicitly, so it gets the same
    /// compile-time pin — a parameter or return-type change is a compile
    /// error, not a silent ledger drift.
    pub fn pin_suite_run(
        suite: &ConformanceSuite,
        harness: &mut AgentHarness,
        handle: impl Fn(&mut AgentHarness, &str) -> Option<String>,
    ) -> SuiteReport {
        suite.run(harness, handle)
    }

    /// Sync faces: the fn-pointer coercion checks the EXACT signature.
    pub fn sync_pins() {
        type NewFace = fn(
            Arc<dyn shadow_provider::Provider>,
            Arc<ToolRegistry>,
            &Arc<ToolContext>,
        ) -> AgentHarness;
        // The v5-registered face: `new_with_limits` carries the resolved
        // `[compaction]` collapse settings as its fifth parameter.
        type NewWithLimitsFace = fn(
            Arc<dyn shadow_provider::Provider>,
            Arc<ToolRegistry>,
            &Arc<ToolContext>,
            shadow_config::SessionLimits,
            shadow_config::CollapseSettings,
        ) -> AgentHarness;
        let _: NewFace = AgentHarness::new;
        let _: NewWithLimitsFace = AgentHarness::new_with_limits;
        let _: fn(AgentLoop) -> AgentHarness = AgentHarness::from_assembled;
        let _: fn(&mut AgentHarness) -> Vec<shadow_protocol::Event> =
            AgentHarness::harvest_background_faces;
        let _: fn(&mut AgentHarness, &str) -> Result<(), SdkError> = AgentHarness::inject;
        let _: fn(&mut AgentHarness) = AgentHarness::cancel;
        let _: fn(&mut AgentHarness) = AgentHarness::reset;
        let _: fn(&AgentHarness) -> bool = AgentHarness::is_cancelled;
        let _: fn(&AgentHarness) -> shadow_protocol::Event = AgentHarness::interrupt_event;
        let _: fn(&mut tokio::process::Command) -> Result<RpcClient, RpcClientError> =
            RpcClient::spawn;
        let _: fn() -> ConformanceSuite = default_suite;
        let _: fn(Option<&str>, &ExpectedOutcome) -> Result<(), String> =
            shadow_sdk::conformance::evaluate_response;
        let _: fn(&str) -> Result<ConformanceSuite, String> = ConformanceSuite::from_jsonl;
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one pinned item per assertion: the frozen surface reads as one linear checklist"
)]
fn test_sdk_type_surface_frozen() {
    // -- The embedder-visible types (the facade re-exports included, SD-8):
    //    the full-path strings pin module AND name. --
    assert_eq!(
        std::any::type_name::<AgentHarness>(),
        "shadow_sdk::harness::AgentHarness"
    );
    assert_eq!(
        std::any::type_name::<SdkError>(),
        "shadow_sdk::harness::SdkError"
    );
    assert_eq!(
        std::any::type_name::<shadow_sdk::ToolRegistry>(),
        "shadow_core::toolkit::ToolRegistry"
    );
    assert_eq!(
        std::any::type_name::<shadow_sdk::ToolContext>(),
        "shadow_core::toolkit::ToolContext"
    );
    assert_eq!(
        std::any::type_name::<shadow_sdk::HookRegistry>(),
        "shadow_hooks::registry::HookRegistry"
    );
    assert_eq!(
        std::any::type_name::<RpcClient>(),
        "shadow_sdk::client::RpcClient"
    );
    assert_eq!(
        std::any::type_name::<RpcClientError>(),
        "shadow_sdk::client::RpcClientError"
    );
    assert_eq!(
        std::any::type_name::<ConformanceCase>(),
        "shadow_sdk::conformance::ConformanceCase"
    );
    assert_eq!(
        std::any::type_name::<ConformanceSuite>(),
        "shadow_sdk::conformance::ConformanceSuite"
    );
    assert_eq!(
        std::any::type_name::<ExpectedOutcome>(),
        "shadow_sdk::conformance::ExpectedOutcome"
    );
    assert_eq!(
        std::any::type_name::<SuiteReport>(),
        "shadow_sdk::conformance::SuiteReport"
    );

    // -- The free functions (path references: a rename or removal breaks
    //    compilation; `serve` is generic and pinned by the real call in
    //    `serve_face_stays_callable` below) --
    let _ = shadow_sdk::gated_context;
    let _ = shadow_sdk::gated_context_with_model;
    let _ = handle_rpc;
    let _ = default_suite;

    // -- The AgentHarness control plane (constructor path references) --
    let _ = AgentHarness::new;
    let _ = AgentHarness::from_assembled;
    let _ = AgentHarness::new_with_limits;
    let _ = AgentHarness::context;
    let _ = AgentHarness::system_prompt;
    let _ = AgentHarness::model;
    let _ = AgentHarness::last_events;
    let _ = AgentHarness::subscribe;
    let _ = AgentHarness::agent_ref;
    let _ = AgentHarness::agent_mut;
    let _ = AgentHarness::harvest_background_faces;
    let _ = AgentHarness::is_cancelled;
    let _ = AgentHarness::interrupt_event;
    let _ = AgentHarness::cancel;
    let _ = AgentHarness::reset;
    let _ = AgentHarness::override_system_prompt;
    let _ = AgentHarness::with_custom_baseline;
    let _ = AgentHarness::inject;
    let _ = AgentHarness::submit_prompt;
    let _ = AgentHarness::submit_prompt_with_images;
    let _ = AgentHarness::compact;
    let _ = AgentHarness::start;
    let _ = AgentHarness::steer;

    // -- The error vocabulary (variant renames break) --
    let operation = SdkError::Operation(String::new());
    let interrupted = SdkError::Interrupted;
    let turn = SdkError::Turn(String::new());
    assert!(matches!(operation, SdkError::Operation(_)));
    assert!(matches!(interrupted, SdkError::Interrupted));
    assert!(matches!(turn, SdkError::Turn(_)));

    // -- The conformance outcome vocabulary (the SD-2 shapes are frozen) --
    let result_outcome = ExpectedOutcome::Result {
        result_field: None,
        ok: None,
    };
    let error_outcome = ExpectedOutcome::Error { code: 0 };
    let silent_outcome = ExpectedOutcome::Silent;
    assert!(matches!(result_outcome, ExpectedOutcome::Result { .. }));
    assert!(matches!(error_outcome, ExpectedOutcome::Error { .. }));
    assert!(matches!(silent_outcome, ExpectedOutcome::Silent));

    // -- The ledger (contract 034): v1 baseline registered, v2 carried --
    let ledger = shadow_contract::shipped_changelog();
    let sdk_versions: Vec<u32> = ledger
        .steps()
        .iter()
        .map(|step| &step.change)
        .filter(|change| change.surface == shadow_contract::Surface::Sdk)
        .map(|change| change.version)
        .collect();
    assert!(
        sdk_versions.contains(&1),
        "the Surface::Sdk v1 frozen baseline is registered: {sdk_versions:?}"
    );
    assert_eq!(
        ledger.latest_version(shadow_contract::Surface::Sdk),
        7,
        "the ledger carries v2 (handle_rpc/conformance), v3 (client faces), v4 (exit background harvest), \
         v5 (new_with_limits collapse parameter), v6 (agent_mut) and v7 (with_custom_baseline): \
         {sdk_versions:?}"
    );
}

#[tokio::test]
async fn serve_face_stays_callable() {
    // `serve` cannot bind as a value (generic over the reader), so its name
    // is pinned by a real call: EOF on the reader ends the session with Ok
    // (the mixed-dispatch face's exit arm).
    let provider: std::sync::Arc<dyn shadow_provider::Provider> = std::sync::Arc::new(
        shadow_core::agent::ScriptedProvider::new("surface", Vec::new()),
    );
    let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
    let context = std::sync::Arc::new(shadow_sdk::gated_context(
        std::env::temp_dir(),
        std::env::temp_dir(),
    ));
    let harness = std::sync::Arc::new(tokio::sync::Mutex::new(AgentHarness::new(
        provider, registry, &context,
    )));
    let (client_io, server_io) = tokio::io::duplex(1024);
    drop(client_io);
    let sink: std::sync::Arc<dyn Fn(&str) + Send + Sync> = std::sync::Arc::new(|_line| {});
    let result = serve(harness, tokio::io::BufReader::new(server_io), sink).await;
    assert!(
        result.is_ok(),
        "the serve face stays callable over EOF: {result:?}"
    );
}
