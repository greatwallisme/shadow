spec: task
name: "shadow-111-m3-review-test-effectiveness"
inherits: project
tags: [m3, review-fix, test, class-level, test-effectiveness, done]
depends: [shadow-102-m3-compaction-production-trigger, shadow-100-m3-anthropic-resilience, shadow-101-m3-subagent-production-wiring]
estimate: 1d
---

## 意图

处置 M3 七轮评审四条**测试有效性** findings——R7 教训：合约场景只钉「有测试且通过」，未钉「测试能捕获缺陷的反向实现」：

1. **micro 压缩测试时钟错配**（agent/mod.rs:3494 `loop_with_compactor`）：Compactor 默认 SystemClock（compaction/mod.rs:222 未 `with_clock`），loop 却用 AdjustableClock（基 2026-08-14）——`time_based_applies` 读压缩器时钟，真实日期偏移 ≈4 天恒大于 `TIME_BASED_IDLE`，`clock.advance` 装饰性，测试换任何窗口值都绿。
2. **`test_warmup_not_breaker_gated` 空测试**（anthropic/tests.rs:1409）：零断言、breaker 从未打开（streak 1/5），注释声称的「sustained 500s 强制打开」与代码不符——任何实现（含 breaker-gated）都通过；且 warm-up 仅在首个请求（NotWarmed）触发而彼时 breaker 必闭合，「warm-up 不被门控」排序不可观测。
3. **invariant_guards rpc 反绕过断言空操作**（invariant_guards.rs:860-867）：split `"pub async fn rpc"` 永不匹配（rpc.rs:16 实为 `pub async fn run`）→ 断言查空串恒真。
4. **101 prompt 解析「修复」no-op 记录**（subagent/mod.rs:458）：新旧代码对全部输入行为相同（git show ae5ed2b 实证），spec 101 的 F13 记录基于旧代码误读——修复无行为变化，新测试钉的是从未变过的行为。

**交互推演**：测试有效性的判据 = 「把缺陷实现撤掉/反转，测试必须红」。修复触碰的既有机制：时钟注入链（AgentLoop + Compactor 双时钟）、熔断器/warm-up 状态机、字符串结构守卫、spec 记录（决策纠错例外：[[shadow-fix-contract-vs-modify-base]] 允许改原决策错误的合约）。

## 已定决策

- **时钟注入贯穿组合体**：`loop_with_compactor`（及同类测试辅助）对 Compactor 调 `with_clock` 注入与 loop 同一 AdjustableClock；`time_based_applies` 的测试断言改为「advance 前后行为可区分」——不 advance 时不触发、advance 后触发，反向实现（时钟错配）测试必须红。
- **空测试重写为可观测断言**：`test_warmup_not_breaker_gated` 删除或重写——改为断言单次请求后的 `warmup_status`（对 500 端点 warm-up 失败 → `WarmupStatus::Failed`）与真实请求错误类型；注释声称的场景（open breaker + 首请求 warm-up）不可观测，如实标注为不可钉并删除误导注释。
- **守卫锚点修正**：rpc 反绕过守卫的 split 锚点改 `"pub async fn run"`（rpc.rs 生产主函数真名），断言恢复有效；同族守卫（run.rs 的 `"pub async fn run("` 锚点）一并核查。
- **101 no-op 记录修正（决策纠错例外）**：spec 101 的意图/决策段补注「F13 基于旧代码误读，修复无行为变化，测试钉既有行为」；测试保留（行为正确）但断言注释改「pins pre-existing passthrough」；不新增行为代码。
- **测试有效性结构守卫**：新增守卫断言 `loop_with_compactor` 测试辅助对 Compactor 调用 `with_clock`（或等价断言 Compactor 时钟与 loop 时钟同源）——时钟错配不得回潮。
- **零回归纪律**：111 只改测试与记录，不改生产行为——`test_micro_compaction_fires_in_turn`、`test_micro_compaction_short_circuits_auto` 断言语义不变（修正后仍然绿），`test_warmup_passes_strict_endpoint` 等既有 warm-up 测试不动。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs 测试（loop_with_compactor 时钟注入 + 测试）
- crates/shadow-provider/src/anthropic/tests.rs（空测试重写）
- crates/shadow-cli/tests/invariant_guards.rs（守卫锚点修正）
- specs/shadow-101-m3-subagent-production-wiring.spec.md（F13 no-op 记录补注，仅决策纠错例外）
- crates/shadow-core/src/subagent/tests.rs（注释修正，行为断言不动）

### 禁止做
- 不允许改动生产行为代码（本合约只修测试与记录）
- 不允许删除 `test_micro_compaction_fires_in_turn` 等既有断言语义（时钟修正后仍绿）
- 不允许在测试中用「无断言」或「恒真断言」替代可观测断言（空测试形态点名禁止）
- 不允许把 101 的 no-op 修复反向实现（行为不得改变）

## 完成条件

场景: 时钟注入贯穿组合体（critical）
  测试:
    过滤: test_micro_compaction_fires_in_turn
    层级: 单元
  假设 loop 与 Compactor 共享同一 AdjustableClock
  当 不 advance 时钟直接运行（未跨 30 分钟窗口）
  那么 micro 压缩不触发
  当 advance 超过 TIME_BASED_IDLE 后运行
  那么 micro 压缩触发

场景: 时钟错配反向捕获
  测试:
    过滤: test_micro_compaction_clock_injected_guard
    层级: 守卫
  当 检查测试辅助 loop_with_compactor 源码
  那么 对 Compactor 调用 with_clock 且注入与 loop 同一时钟实例
  并且 不 advance 时钟时测试必须不触发（撤掉 with_clock 测试必须红）

场景: warm-up 测试可观测断言
  测试:
    过滤: test_warmup_not_breaker_gated
    层级: 单元
  当 对 500 端点单次请求
  那么 warmup_status 为 Failed（warm-up 失败降级）
  并且 真实请求返回 Upstream 错误（非 CircuitOpen）
  并且 测试含至少一个断言

场景: rpc 反绕过守卫恢复有效
  测试:
    过滤: test_build_agent_shares_subagent_wiring
    层级: 集成
  当 检查 invariant_guards.rs 守卫源码
  那么 rpc 锚点 split 目标为 "pub async fn run"
  并且 该断言在 rpc.rs 含裸 AgentLoop::new 时必失败（撤掉守卫修复测试必须红）

场景: 101 no-op 记录修正
  测试:
    过滤: test_task_runner_bare_prompt_passthrough
    层级: 单元
  当 检查 spec 101 文本
  那么 意图段注明 F13 为旧代码误读、修复无行为变化
  并且 该测试断言原样保留（钉既有透传行为）
