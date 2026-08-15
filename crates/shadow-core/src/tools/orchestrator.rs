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
use tokio::task::JoinSet;

use super::{
    AGGREGATE_LIMIT_CHARS, SINGLE_RESULT_LIMIT_CHARS, Tool, ToolCallOutcome, ToolCallRequest,
    ToolContext, ToolRegistry, materialize_result_limited,
};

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
    /// Results backfill in `original_order`. Read-only tools run concurrently;
    /// state-changing tools run one at a time. The aggregate result never
    /// exceeds [`ResultLimits::aggregate_chars`].
    pub async fn execute(
        &self,
        ctx: Arc<ToolContext>,
        calls: Vec<ToolCallRequest>,
    ) -> Vec<ToolCallOutcome> {
        let limits = self.limits;
        let mut outcomes: Vec<Option<ToolCallOutcome>> = vec![None; calls.len()];
        let mut parallel = Vec::new();
        let mut serialized = Vec::new();
        for call in calls {
            match self.registry.get(&call.tool_name).cloned() {
                None => {
                    outcomes[call.original_order] = Some(ToolCallOutcome {
                        call_id: call.call_id.clone(),
                        ok: false,
                        reference: ToolResultRef::Inline(format!(
                            "unknown tool: {}",
                            call.tool_name
                        )),
                        budget_kind: "error".to_owned(),
                    });
                }
                Some(tool) if tool.definition().is_concurrency_safe => parallel.push((call, tool)),
                Some(tool) => serialized.push((call, tool)),
            }
        }

        // Read-only tools run concurrently on the runtime. Record each spawned
        // call's id so a panicking task can still be backfilled with an error.
        let parallel_ids: Vec<(usize, String)> = parallel
            .iter()
            .map(|(c, _)| (c.original_order, c.call_id.clone()))
            .collect();
        let mut join = JoinSet::new();
        for (call, tool) in parallel {
            let ctx = Arc::clone(&ctx);
            let timeout = ctx.timeout;
            join.spawn(async move {
                let outcome = run_one(tool, ctx, call, timeout, limits.single_result_chars).await;
                (outcome.original_order, outcome.outcome)
            });
        }
        while let Some(joined) = join.join_next().await {
            if let Ok((order, outcome)) = joined {
                outcomes[order] = Some(outcome);
            }
        }
        // A panicked parallel tool leaves its slot empty; backfill it so the
        // result vector never shrinks (which would misattribute call ids).
        for (order, call_id) in parallel_ids {
            if outcomes[order].is_none() {
                outcomes[order] = Some(ToolCallOutcome {
                    call_id,
                    ok: false,
                    reference: ToolResultRef::Inline("tool panicked".to_owned()),
                    budget_kind: "error".to_owned(),
                });
            }
        }

        // State-changing tools run strictly one at a time.
        for (call, tool) in serialized {
            let timeout = ctx.timeout;
            let outcome = run_one(
                tool,
                Arc::clone(&ctx),
                call,
                timeout,
                limits.single_result_chars,
            )
            .await;
            outcomes[outcome.original_order] = Some(outcome.outcome);
        }

        apply_aggregate_budget(
            outcomes.into_iter().flatten().collect(),
            limits.aggregate_chars,
        )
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
/// running total exceeds `limit`.
fn apply_aggregate_budget(
    mut outcomes: Vec<ToolCallOutcome>,
    limit: usize,
) -> Vec<ToolCallOutcome> {
    let mut total = 0usize;
    let mut degraded = false;
    for outcome in &mut outcomes {
        if degraded {
            outcome.ok = false;
            outcome.reference =
                ToolResultRef::Inline("aggregate budget exceeded (degraded)".to_owned());
            "aggregate_degraded".clone_into(&mut outcome.budget_kind);
            continue;
        }
        if let ToolResultRef::Inline(text) = &outcome.reference {
            total += text.chars().count();
            if total > limit {
                degraded = true;
                outcome.ok = false;
                outcome.reference =
                    ToolResultRef::Inline("aggregate budget exceeded (degraded)".to_owned());
                "aggregate_degraded".clone_into(&mut outcome.budget_kind);
            }
        }
    }
    outcomes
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
}
