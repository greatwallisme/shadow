//! Four-layer orchestration (contract 006): registry → router → orchestrator →
//! executor.
//!
//! - **Router**: resolves each call to a registered tool, rejecting unknowns.
//! - **Orchestrator**: applies the concurrency admission gate (read-only tools
//!   in parallel, state-changing tools serialized), the single-result spill
//!   budget (50K) and the per-turn aggregate budget (200K), plus timeouts.
//! - **Executor**: runs the tool itself.

use std::sync::Arc;
use std::time::Duration;

use shadow_protocol::ToolResultRef;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::{
    AGGREGATE_LIMIT_CHARS, SINGLE_RESULT_LIMIT_CHARS, Tool, ToolCallOutcome, ToolCallRequest,
    ToolContext, ToolRegistry, materialize_result_limited,
};

/// Maximum concurrent read-only tool executions per batch (contract 043): the
/// parallel admission gate is bounded so a single provider batch cannot spawn
/// an unbounded fan-out of worker tasks.
pub const PARALLEL_LIMIT: usize = 8;

/// Tunable result budgets (contract 006).
#[derive(Debug, Clone, Copy)]
pub struct ResultLimits {
    /// Max chars inlined per result; beyond this the result spills to disk.
    pub single_result_chars: usize,
    /// Max aggregate chars backfilled per turn.
    pub aggregate_chars: usize,
}

impl Default for ResultLimits {
    fn default() -> Self {
        Self {
            single_result_chars: SINGLE_RESULT_LIMIT_CHARS,
            aggregate_chars: AGGREGATE_LIMIT_CHARS,
        }
    }
}

/// Orchestrates tool execution with concurrency admission and result budgets.
#[derive(Debug)]
pub struct ToolOrchestrator {
    registry: Arc<ToolRegistry>,
    limits: ResultLimits,
}

impl ToolOrchestrator {
    /// Creates an orchestrator over a registry.
    #[must_use]
    pub fn new(registry: Arc<ToolRegistry>, limits: ResultLimits) -> Self {
        Self { registry, limits }
    }

    /// Executes a batch of tool calls.
    ///
    /// Results backfill in `original_order`. Read-only tools run concurrently
    /// (bounded by [`PARALLEL_LIMIT`]); state-changing tools run one at a time.
    /// The batch is walked in `original_order` so a same-batch read after a
    /// write observes the new content (contract 043): a run of consecutive
    /// read-only calls forms a parallel segment, and each state-changing call
    /// runs alone after the preceding segment completes. The aggregate result
    /// never exceeds [`ResultLimits::aggregate_chars`] — spilled bytes count
    /// toward the cap.
    pub async fn execute(
        &self,
        ctx: Arc<ToolContext>,
        calls: Vec<ToolCallRequest>,
    ) -> Vec<ToolCallOutcome> {
        let limits = self.limits;
        let mut outcomes: Vec<Option<ToolCallOutcome>> = vec![None; calls.len()];
        let mut resolved = Vec::new();
        for call in calls {
            let original_order = call.original_order;
            match self.registry.get(&call.tool_name).cloned() {
                None => {
                    outcomes[original_order] = Some(ToolCallOutcome {
                        call_id: call.call_id.clone(),
                        ok: false,
                        reference: ToolResultRef::Inline(format!(
                            "unknown tool: {}",
                            call.tool_name
                        )),
                        budget_kind: "error".to_owned(),
                    });
                }
                Some(tool) => resolved.push((call, tool)),
            }
        }
        // Iterate the batch in `original_order`: read-only runs are grouped
        // into parallel segments, each state-changing call is a barrier.
        resolved.sort_by_key(|(call, _)| call.original_order);
        let semaphore = Arc::new(Semaphore::new(PARALLEL_LIMIT));
        let mut index = 0usize;
        while index < resolved.len() {
            let mut segment_end = index;
            while segment_end < resolved.len()
                && resolved[segment_end].1.definition().is_concurrency_safe
            {
                segment_end += 1;
            }
            if segment_end > index {
                run_parallel_segment(
                    &mut outcomes,
                    &resolved[index..segment_end],
                    &semaphore,
                    Arc::clone(&ctx),
                    limits.single_result_chars,
                )
                .await;
                index = segment_end;
            }
            if index < resolved.len() {
                // One state-changing call, guarded against panics so a buggy
                // tool cannot tear down the whole turn (contract 043).
                let (call, tool) = resolved[index].clone();
                let order = call.original_order;
                let call_id = call.call_id.clone();
                let mut join = JoinSet::new();
                let timeout = ctx.timeout;
                join.spawn(run_one(
                    tool,
                    Arc::clone(&ctx),
                    call,
                    timeout,
                    limits.single_result_chars,
                ));
                let outcome = match join.join_next().await {
                    Some(Ok(ordered)) => ordered.outcome,
                    _ => panicked_outcome(call_id),
                };
                outcomes[order] = Some(outcome);
                index += 1;
            }
        }

        apply_aggregate_budget(
            outcomes.into_iter().flatten().collect(),
            limits.aggregate_chars,
        )
    }
}

/// Runs a contiguous run of read-only calls concurrently, bounded by
/// `semaphore`. A panicking task is backfilled with a `tool panicked` result so
/// the outcome vector never shrinks (which would misattribute call ids).
async fn run_parallel_segment(
    outcomes: &mut [Option<ToolCallOutcome>],
    segment: &[(ToolCallRequest, Arc<dyn Tool>)],
    semaphore: &Arc<Semaphore>,
    ctx: Arc<ToolContext>,
    single_limit: usize,
) {
    let ids: Vec<(usize, String)> = segment
        .iter()
        .map(|(call, _)| (call.original_order, call.call_id.clone()))
        .collect();
    let mut join = JoinSet::new();
    for (call, tool) in segment {
        let permit = Arc::clone(semaphore)
            .acquire_owned()
            .await
            .expect("semaphore never closed");
        let ctx = Arc::clone(&ctx);
        let timeout = ctx.timeout;
        let call = call.clone();
        let tool = Arc::clone(tool);
        join.spawn(async move {
            let _permit = permit;
            let ordered = run_one(tool, ctx, call, timeout, single_limit).await;
            (ordered.original_order, ordered.outcome)
        });
    }
    while let Some(joined) = join.join_next().await {
        if let Ok((order, outcome)) = joined {
            outcomes[order] = Some(outcome);
        }
    }
    for (order, call_id) in ids {
        if outcomes[order].is_none() {
            outcomes[order] = Some(panicked_outcome(call_id));
        }
    }
}

/// A `tool panicked` outcome for a call whose task panicked (or whose slot was
/// otherwise left empty).
fn panicked_outcome(call_id: String) -> ToolCallOutcome {
    ToolCallOutcome {
        call_id,
        ok: false,
        reference: ToolResultRef::Inline("tool panicked".to_owned()),
        budget_kind: "error".to_owned(),
    }
}

/// A tool execution result plus its backfill slot.
struct OrderedOutcome {
    original_order: usize,
    outcome: ToolCallOutcome,
}

/// Runs one tool call with a timeout and result budgeting.
async fn run_one(
    tool: Arc<dyn Tool>,
    ctx: Arc<ToolContext>,
    call: ToolCallRequest,
    timeout: Duration,
    single_limit: usize,
) -> OrderedOutcome {
    let original_order = call.original_order;
    let call_id = call.call_id;
    let executed = tokio::time::timeout(timeout, tool.run(ctx.as_ref(), call.arguments)).await;
    let outcome = match executed {
        Ok(Ok(output)) => {
            // Contract-033 chokepoint: results of tools that declare
            // external output are sanitized here, at the single dispatch
            // boundary every tool result passes through — an
            // external-output tool cannot ship unsanitized by forgetting
            // an in-tool call (tools may still sanitize earlier when they
            // need the report for events; double application is a no-op
            // because the canonical pipeline is idempotent on already
            // wrapped text: the boundary marker lines contain no
            // strippable characters and are re-wrapped unchanged).
            let text = if tool.definition().external_output {
                shadow_sanitize::sanitize_for_model_context(&output.text)
            } else {
                output.text
            };
            match materialize_result_limited(&ctx.spill_dir, &call_id, &text, single_limit) {
                Ok(reference) => {
                    let budget_kind = if reference.is_spilled() {
                        "spilled".to_owned()
                    } else {
                        "inline".to_owned()
                    };
                    ToolCallOutcome {
                        call_id: call_id.clone(),
                        ok: !output.is_error,
                        reference,
                        budget_kind,
                    }
                }
                Err(e) => ToolCallOutcome {
                    call_id: call_id.clone(),
                    ok: false,
                    reference: ToolResultRef::Inline(format!("spill failed: {e}")),
                    budget_kind: "error".to_owned(),
                },
            }
        }
        Ok(Err(error)) => ToolCallOutcome {
            call_id: call_id.clone(),
            ok: false,
            reference: ToolResultRef::Inline(error.to_string()),
            budget_kind: "error".to_owned(),
        },
        Err(_) => ToolCallOutcome {
            call_id: call_id.clone(),
            ok: false,
            reference: ToolResultRef::Inline("tool timed out".to_owned()),
            budget_kind: "error".to_owned(),
        },
    };
    OrderedOutcome {
        original_order,
        outcome,
    }
}

/// Enforces the per-turn aggregate budget: later results are degraded once the
/// running total exceeds `limit`. Both inlined text and spilled result bytes
/// count toward the cap, so a batch of oversized (spilled) results cannot
/// escape the budget (contract 043).
fn apply_aggregate_budget(
    mut outcomes: Vec<ToolCallOutcome>,
    limit: usize,
) -> Vec<ToolCallOutcome> {
    let mut total = 0usize;
    let mut degraded = false;
    for outcome in &mut outcomes {
        if degraded {
            degrade(outcome);
            continue;
        }
        let size = match &outcome.reference {
            ToolResultRef::Inline(text) => Some(text.chars().count()),
            ToolResultRef::Spilled { path } => spilled_bytes(path),
        };
        if let Some(size) = size {
            total += size;
            if total > limit {
                degraded = true;
                degrade(outcome);
            }
        }
    }
    outcomes
}

/// Marks one outcome as aggregate-budget degraded.
fn degrade(outcome: &mut ToolCallOutcome) {
    outcome.ok = false;
    outcome.reference = ToolResultRef::Inline("aggregate budget exceeded (degraded)".to_owned());
    "aggregate_degraded".clone_into(&mut outcome.budget_kind);
}

/// The on-disk byte count of a spilled result, parsed back from its `file://`
/// preview path. `None` when the file is gone or the URL is unparsable.
fn spilled_bytes(path_url: &str) -> Option<usize> {
    let raw = path_url.strip_prefix("file://")?;
    // `file_url` emits an absolute path; on Windows that is `/C:/…`, so one
    // leading slash is dropped to recover the drive path, while the leading
    // slash is kept on unix.
    let path = if raw.len() >= 3 && raw.as_bytes().get(1) == Some(&b':') {
        raw.strip_prefix('/').unwrap_or(raw)
    } else {
        raw
    };
    std::fs::metadata(path).ok().map(|meta| meta.len() as usize)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ResultLimits, ToolOrchestrator};
    use crate::tools::{
        InterruptBehavior, Tool, ToolCallRequest, ToolContext, ToolDefinition, ToolError,
        ToolOutput, ToolRegistry,
    };

    /// A read-only tool that records concurrent executions via an atomic counter.
    #[derive(Debug)]
    struct ReadTool {
        def: ToolDefinition,
        concurrent: Arc<std::sync::atomic::AtomicUsize>,
        max_seen: Arc<std::sync::atomic::AtomicUsize>,
        value: String,
    }

    impl Tool for ReadTool {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
            Box::pin(async move {
                let now = self
                    .concurrent
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                self.max_seen
                    .fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                self.concurrent
                    .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                Ok(ToolOutput::ok(self.value.clone()))
            })
        }
    }

    fn read_tool(
        name: &str,
        value: &str,
        concurrent: Arc<std::sync::atomic::AtomicUsize>,
        max: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Arc<dyn Tool> {
        Arc::new(ReadTool {
            def: ToolDefinition {
                name: name.to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: true,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: false,
            },
            concurrent,
            max_seen: max,
            value: value.to_owned(),
        })
    }

    fn call(order: usize, id: &str, tool: &str) -> ToolCallRequest {
        ToolCallRequest {
            call_id: id.to_owned(),
            tool_name: tool.to_owned(),
            arguments: serde_json::json!({}),
            original_order: order,
        }
    }

    fn temp_ctx() -> Arc<ToolContext> {
        let dir = std::env::temp_dir().join(format!("shadow-orch-tests-{}", std::process::id()));
        Arc::new(ToolContext::new(std::env::temp_dir(), dir))
    }

    #[tokio::test]
    async fn test_ordered_result_backfill() {
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        for i in 0..3 {
            registry.register(read_tool(
                &format!("t{i}"),
                &format!("value-{i}"),
                Arc::clone(&concurrent),
                Arc::clone(&max),
            ));
        }
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let calls = vec![
            call(0, "c0", "t2"),
            call(1, "c1", "t1"),
            call(2, "c2", "t0"),
        ];
        let outcomes = orchestrator.execute(temp_ctx(), calls).await;
        // Results backfill in original order (0=t2's "value-2", 1=t1, 2=t0).
        assert_eq!(outcomes[0].call_id, "c0");
        assert_eq!(
            outcomes[0].reference.as_inline().map(str::to_owned),
            Some("value-2".to_owned())
        );
        assert_eq!(
            outcomes[1].reference.as_inline().map(str::to_owned),
            Some("value-1".to_owned())
        );
        assert_eq!(
            outcomes[2].reference.as_inline().map(str::to_owned),
            Some("value-0".to_owned())
        );
    }

    #[tokio::test]
    async fn test_concurrency_admission_gate() {
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry.register(read_tool(
            "r1",
            "a",
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        registry.register(read_tool(
            "r2",
            "b",
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let calls = vec![call(0, "c0", "r1"), call(1, "c1", "r2")];
        orchestrator.execute(temp_ctx(), calls).await;
        // Two read-only tools ran concurrently (overlap observed).
        assert!(max.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn test_single_result_over_limit() {
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry.register(read_tool(
            "big",
            &"z".repeat(60_000),
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let outcomes = orchestrator
            .execute(temp_ctx(), vec![call(0, "cbig", "big")])
            .await;
        let ref_ = &outcomes[0].reference;
        assert!(ref_.is_spilled(), "oversized result spills to disk");
        assert_eq!(outcomes[0].budget_kind, "spilled");
    }

    #[tokio::test]
    async fn test_unknown_tool_rejected() {
        let registry = ToolRegistry::new();
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let outcomes = orchestrator
            .execute(temp_ctx(), vec![call(0, "c0", "does_not_exist")])
            .await;
        assert!(!outcomes[0].ok);
        assert!(
            outcomes[0]
                .reference
                .as_inline()
                .is_some_and(|t| t.contains("unknown tool"))
        );
    }
    /// A state-changing tool that records overlap via an atomic counter.
    #[derive(Debug)]
    struct WriteTool {
        def: ToolDefinition,
        concurrent: Arc<std::sync::atomic::AtomicUsize>,
        max_seen: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Tool for WriteTool {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
            Box::pin(async move {
                let now = self
                    .concurrent
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                self.max_seen
                    .fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                self.concurrent
                    .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                Ok(ToolOutput::ok("written"))
            })
        }
    }

    fn write_tool(
        name: &str,
        concurrent: Arc<std::sync::atomic::AtomicUsize>,
        max: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Arc<dyn Tool> {
        Arc::new(WriteTool {
            def: ToolDefinition {
                name: name.to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: false,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: false,
            },
            concurrent,
            max_seen: max,
        })
    }

    /// A deliberately slow tool used for timeout tests.
    #[derive(Debug)]
    struct SlowTool {
        def: ToolDefinition,
    }

    impl Tool for SlowTool {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Ok(ToolOutput::ok("slow"))
            })
        }
    }

    #[tokio::test]
    async fn test_write_tools_serialized() {
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry.register(write_tool("w1", Arc::clone(&concurrent), Arc::clone(&max)));
        registry.register(write_tool("w2", Arc::clone(&concurrent), Arc::clone(&max)));
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let calls = vec![call(0, "c0", "w1"), call(1, "c1", "w2")];
        orchestrator.execute(temp_ctx(), calls).await;
        // At most one write tool ran at a time.
        assert_eq!(max.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_aggregate_over_limit() {
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        let big = "z".repeat(70_000);
        registry.register(read_tool(
            "big1",
            &big,
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        registry.register(read_tool(
            "big2",
            &big,
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        registry.register(read_tool(
            "big3",
            &big,
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        let limits = ResultLimits {
            single_result_chars: 100_000,
            aggregate_chars: 150_000,
        };
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), limits);
        let calls = vec![
            call(0, "c0", "big1"),
            call(1, "c1", "big2"),
            call(2, "c2", "big3"),
        ];
        let outcomes = orchestrator.execute(temp_ctx(), calls).await;
        let degraded = outcomes
            .iter()
            .filter(|o| o.budget_kind == "aggregate_degraded")
            .count();
        assert!(
            degraded >= 1,
            "later results are degraded once the budget is exceeded"
        );
        let total: usize = outcomes
            .iter()
            .filter_map(|o| o.reference.as_inline().map(|t| t.chars().count()))
            .sum();
        assert!(
            total <= 150_000 + 100_000,
            "aggregate never jumps far past the cap"
        );
    }

    #[tokio::test]
    async fn test_interrupt_timeout_aborts() {
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(SlowTool {
            def: ToolDefinition {
                name: "slow".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: false,
                interrupt_behavior: InterruptBehavior::Block,
                external_output: false,
            },
        }));
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let mut ctx = temp_ctx();
        Arc::get_mut(&mut ctx).expect("unique arc").timeout = std::time::Duration::from_millis(5);
        let outcomes = orchestrator.execute(ctx, vec![call(0, "c0", "slow")]).await;
        assert!(!outcomes[0].ok);
        assert!(
            outcomes[0]
                .reference
                .as_inline()
                .is_some_and(|t| t.contains("timed out"))
        );
    }

    #[tokio::test]
    async fn test_parallel_gate_respects_semaphore_limit() {
        // 200 read-only calls in one batch: the parallel admission gate caps
        // concurrency at PARALLEL_LIMIT and every call completes (contract 043).
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry.register(read_tool(
            "r",
            "v",
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        let calls: Vec<ToolCallRequest> = (0..200)
            .map(|i| call(i, &format!("c{i}"), "r"))
            .collect();
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let outcomes = orchestrator.execute(temp_ctx(), calls).await;
        assert_eq!(outcomes.len(), 200, "every call backfills a slot");
        assert!(
            outcomes.iter().all(|o| o.ok),
            "all bounded-parallel calls succeed"
        );
        let max_seen = max.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            max_seen <= super::PARALLEL_LIMIT,
            "concurrency capped at {} (got {max_seen})",
            super::PARALLEL_LIMIT
        );
    }

    #[tokio::test]
    async fn test_write_then_read_same_batch_consistent() {
        // A mixed batch [write X, read X] preserves original_order semantics: a
        // same-batch read after a write observes the new content (contract 043).
        let (dir, _guard) = temp_cwd();
        let registry = crate::tooling::builtin_registry();
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let ctx = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let calls = vec![
            ToolCallRequest {
                call_id: "cw".to_owned(),
                tool_name: "write".to_owned(),
                arguments: serde_json::json!({ "path": "f.txt", "content": "fresh" }),
                original_order: 0,
            },
            ToolCallRequest {
                call_id: "cr".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({ "path": "f.txt" }),
                original_order: 1,
            },
        ];
        let outcomes = orchestrator.execute(ctx, calls).await;
        assert!(outcomes[0].ok, "write succeeds");
        assert!(
            outcomes[1]
                .reference
                .as_inline()
                .is_some_and(|t| t.contains("fresh")),
            "same-batch read sees the new content"
        );
    }

    #[tokio::test]
    async fn test_serialized_tool_panic_backfills_error() {
        // A panicking state-changing tool is caught and backfilled with `tool
        // panicked`, so the turn is not torn down (contract 043).
        #[derive(Debug)]
        struct PanicWrite;

        impl Tool for PanicWrite {
            fn definition(&self) -> &ToolDefinition {
                static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
                DEF.get_or_init(|| ToolDefinition {
                    name: "panic_write".to_owned(),
                    description: String::new(),
                    input_schema: serde_json::json!({}),
                    is_concurrency_safe: false,
                    interrupt_behavior: InterruptBehavior::Cancel,
                    external_output: false,
                })
            }
            fn run<'a>(
                &'a self,
                _ctx: &'a ToolContext,
                _args: serde_json::Value,
            ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
                Box::pin(async move { panic!("boom") })
            }
        }

        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(PanicWrite));
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let outcomes = orchestrator
            .execute(temp_ctx(), vec![call(0, "c0", "panic_write")])
            .await;
        assert!(!outcomes[0].ok);
        assert!(
            outcomes[0]
                .reference
                .as_inline()
                .is_some_and(|t| t.contains("tool panicked")),
            "panic backfilled, turn continues"
        );
    }

    #[tokio::test]
    async fn test_aggregate_budget_counts_spilled_results() {
        // Spilled bytes count toward the aggregate cap: 5 × 60K results (all
        // over the 50K single limit → spilled) trip the 200K aggregate and the
        // later results degrade (contract 043).
        let concurrent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        let big = "z".repeat(60_000);
        registry.register(read_tool(
            "big",
            &big,
            Arc::clone(&concurrent),
            Arc::clone(&max),
        ));
        let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
        let calls: Vec<ToolCallRequest> = (0..5)
            .map(|i| call(i, &format!("c{i}"), "big"))
            .collect();
        let outcomes = orchestrator.execute(temp_ctx(), calls).await;
        let degraded = outcomes
            .iter()
            .filter(|o| o.budget_kind == "aggregate_degraded")
            .count();
        assert!(
            degraded >= 2,
            "spilled results count toward the aggregate cap (degraded {degraded})"
        );
    }

    /// A guarded temp working directory removed on drop.
    fn temp_cwd() -> (std::path::PathBuf, crate::agent::testutil::TempDirGuard) {
        let guard = crate::agent::testutil::TempDirGuard::new();
        (guard.path().to_path_buf(), guard)
    }
}
