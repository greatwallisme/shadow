spec: task
name: "shadow-067-m1r7-interrupt-behavior"
inherits: project
tags: [m1, review-fix, correctness, tooling, done]
depends: [shadow-006-tool-system, shadow-043-m1r4-tool-pipeline]
estimate: 1d
---
## 意图

处置 M1 第七轮评审发现的 `InterruptBehavior` 零消费缺陷（CONFIRMED）。`ToolDefinition.interrupt_behavior`
（tools/mod.rs:33）定义了两个变体：`Cancel`（超时取消调用并回填错误）与 `Block`（文档语义「阻止后续调用直到
在途调用解决或超时」）；但 `run_one`（orchestrator.rs:217）对所有工具**无条件** `timeout(ctx.timeout)` 包装——
`interrupt_behavior` 字段仅存在于定义与注册赋值，执行路径零读取。后果：声明 `Block` 的工具与 `Cancel` 行为
完全相同，在每调用 30s 超时时被丢弃 future 并回填「tool timed out」——一个需要原子完成的长操作（如安装、迁移、
等待式命令）会被中途打断，side-effect 半完成、结果丢失，`Block` 枚举语义虚设。本合约让编排器消费该字段：
`Cancel` 保持现状；`Block` 工具不施加每调用超时、运行到完成，由 `drive_turn` 的全 turn 超时兜底，串行路径
天然保证后续调用等其完成。

## 已定决策

- `run_one` 依据 `tool.definition().interrupt_behavior` 决定超时策略：`Cancel`（默认）保持每调用 `timeout(ctx.timeout)`、超时丢弃 future 并回填「tool timed out」；`Block` 不施加每调用超时、直接 await 到完成，side-effect 不丢、真实结果可用，由 `drive_turn` 全 turn 超时（`DEFAULT_TURN_TIMEOUT`）兜底整体预算
- Block 工具在串行路径执行（并行段仅含 `is_concurrency_safe` 工具）：在途 Block 调用解决后才进入下一调用，无需额外锁
- 默认值 `Cancel` 不变（tools/mod.rs 与各注册点现状不动），仅编排器消费语义

## 边界

### 允许修改
- crates/shadow-core/src/tools/orchestrator.rs（`run_one` 及测试）

### 禁止做
- 不取消全 turn 超时兜底（Block 工具仍受 `drive_turn` 整体预算约束，不得无限运行）
- 不改变 `Cancel` 默认超时语义与「tool timed out」回填
- 不把 Block 工具放入并行段（与「阻止后续调用直到解决」语义冲突）
- 不新增超时常数；不改变 `ctx.timeout` 默认值

## 完成条件

### Rule: definition-fields-consumed — 每个 ToolDefinition 字段都被编排器消费（类级）

本规则把「ToolDefinition 的每个字段必须被执行路径读取」作为**一个类**约束：字段存在但零消费 = 契约虚设，
任何新增字段未接线即被守卫抓住，而非等评审发现下一个虚设字段（通用守卫在合约 072 常驻）。

场景: ToolDefinition 全部字段在编排路径被读取（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_tool_definition_fields_all_consumed
    层级: 单元
  当 扫描编排器执行路径对 ToolDefinition 各字段（name / description / input_schema / is_concurrency_safe /
  interrupt_behavior / external_output）的读取点
  那么 每个字段至少有一个执行路径读取点（零读取即失败；interrupt_behavior 经本合约接入 run_one）

场景: Block/Cancel 行为差异（行为回归）
  测试:
    过滤: test_block_vs_cancel_behavior_difference
    层级: 单元
  当 同一慢工具分别以 `interrupt_behavior=Block` 与 `interrupt_behavior=Cancel` 声明并执行
  那么 Block 得真实结果、Cancel 得「tool timed out」（行为差异证明字段被实际消费，非仅结构存在）

### Rule: block-runs-to-completion — Block 工具运行到完成

场景: 慢 Block 工具在每调用超时内未完成仍得到真实结果（critical）
  标签: critical
  测试:
    过滤: test_block_tool_runs_to_completion_on_slow
    层级: 单元
  假设 注册一个 `interrupt_behavior=Block`、实际耗时 > ctx.timeout（如 60ms vs 10ms）的工具
  当 orchestrator.execute 单个该调用
  那么 返回该工具的真实输出（ok=true），而非「tool timed out」

场景: 同参数 Cancel 工具仍超时（对照）
  测试:
    过滤: test_cancel_tool_times_out_on_slow
    层级: 单元
  假设 注册一个 `interrupt_behavior=Cancel`、实际耗时 > ctx.timeout 的工具
  当 orchestrator.execute 单个该调用
  那么 返回「tool timed out」错误结果（Cancel 语义不变）

### Rule: block-serializes-following-calls — Block 阻塞后续调用

场景: Block 在途调用解决前后续调用不启动（critical）
  标签: critical
  测试:
    过滤: test_block_tool_blocks_subsequent_calls
    层级: 单元
  假设 注册 [Block 慢工具, Cancel 快工具]，二者共享一个记录 start/end 时刻的原子结构
  当 orchestrator.execute([block_call, cancel_call])
  那么 第二个调用的 start 不早于第一个调用的 end（Block 在途解决后才进入下一调用）

## 排除范围

- 全 turn 超时 / 流空闲超时的机制与常数（合约 038/044 覆盖）
- 各内置工具对 `interrupt_behavior` 的选择（tools/mod.rs 注册值现状不变，本合约只消费语义）
- 并行工具门的准入逻辑（合约 043 覆盖）
