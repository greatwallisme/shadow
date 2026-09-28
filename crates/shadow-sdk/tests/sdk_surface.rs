//! The frozen SDK pub-surface structural guard (contract 034; SD-7).
//!
//! Every embedder-facing pub item of the crate is pinned here — types by
//! their full `type_name` path, functions by path references — so a rename,
//! removal or module move breaks this guard, and the `Surface::Sdk` ledger
//! must carry the v1 frozen baseline plus this campaign's v2 signature
//! change. A pub-surface change without a matching ledger entry is a silent
//! contract violation by construction (the honest scope: renames, removals
//! and moves are caught mechanically; additions are covered by the review
//! discipline that pairs every surface change with this file's list).
//! The v2 signature semantics (`handle_rpc` returning `Option<String>`) are
//! behaviorally pinned by `test_handle_rpc_notification_not_answered` and
//! the suite runner's `Option` handler in `tests/sdk.rs`.

use shadow_sdk::{
    AgentHarness, ConformanceCase, ConformanceSuite, ExpectedOutcome, RpcClient, RpcClientError,
    SdkError, SuiteReport, default_suite, handle_rpc, serve,
};

#[test]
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
        "shadow_core::tools::ToolRegistry"
    );
    assert_eq!(
        std::any::type_name::<shadow_sdk::ToolContext>(),
        "shadow_core::tools::ToolContext"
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
    let _ = AgentHarness::is_cancelled;
    let _ = AgentHarness::interrupt_event;
    let _ = AgentHarness::cancel;
    let _ = AgentHarness::reset;
    let _ = AgentHarness::override_system_prompt;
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
        2,
        "the campaign's signature change is ledgered as v2: {sdk_versions:?}"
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
    let registry = std::sync::Arc::new(shadow_core::tooling::builtin_registry());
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
