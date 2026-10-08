spec: task
name: "shadow-143-m4-turn-boundary-no-hard-ceiling"
inherits: project
tags: [m4, review-fix, core-loop, config, done]
depends: [shadow-002-core-loop, shadow-044-m1r4-core-loop]
estimate: 1d
---
## 意图

处置用户需求变更（2026-08-23）：删除工具迭代轮次硬帽机制。现状 `MAX_TOOL_ITERATIONS = 10`
使真实任务必然被误杀（会话 01a02cc1 实证 57 秒内 21 个工具调用打满 10 轮即终止报错）；
pi（`agent-loop.ts` `while (true)`）、codex（`tasks/regular.rs` + `session/turn.rs` 双层 `loop`，
其注释明确以防 compaction 后仍超限为由不设轮次限制）、claude-code（`--max-turns` 仅作用于
`--print` 无头模式）三家参考实现的主循环均无轮次上限——防无限循环的物理边界是上下文窗口 +
auto-compaction，不是轮次计数。同时整轮超时默认关闭：现默认 2 分钟整轮墙钟在删除轮次帽后
成为下一个撞墙点，且三家参考实现均无整轮墙钟超时（仅流空闲超时）。本合约与 shadow-144
（模型窗口/输出配置化）共同构成回合边界去硬编码。

## 已定决策

- 主循环无轮次上限：`drive_turn` 的 `for _iteration in 0..MAX_TOOL_ITERATIONS` 改为无上限
  `loop`；退出条件仅四种——provider phase 无 tool_calls（纯文本终局）/ `Cancelled` /
  provider 错误（含 EmptyResponse）/ 显式启用的整轮超时
<!-- lint-ack: decision-coverage — 由 unbounded-loop 规则
  test_tool_iterations_unbounded_beyond_legacy_cap 与 test_no_tool_iteration_ceiling_artifacts 覆盖 -->
- 迭代硬帽机制整体删除：`MAX_TOOL_ITERATIONS` 常量、`LoopError::ToolIterationsExhausted`
  变体、kind `"tool_iterations_exhausted"` 错误事件发射、耗尽路径的 assistant 占位注入及全部
  相关测试一并移除（该错误不复存在；038/044/099/107 已随之原地修订）
<!-- lint-ack: decision-coverage — 同上，由 test_no_tool_iteration_ceiling_artifacts 结构守卫覆盖 -->
- 整轮超时改 opt-in：`AgentLoop.turn_timeout` 改为 `Option<Duration>`（默认 `None`，删除
  `DEFAULT_TURN_TIMEOUT` 两分钟默认启用）；`with_turn_timeout` 保留为显式注入点；
  CLI 新增 config 键 `[agent] turn_timeout_secs`（未设或 0 = 不限；正整数 = 启用并按秒转换），
  CLI/SDK 装配点经该单点接线
<!-- lint-ack: decision-coverage — 由 turn-timeout-opt-in 规则三场景覆盖 -->
- 防无限循环边界声明：上下文窗口 + auto-compaction 承担物理边界（窗口配置化由 shadow-144
  承载）；本合约不引入任何替代性轮次计数形态（常量 / 配置键 / 环境变量均不允许）
- 结构守卫防同形改写复活：agent 模块生产代码段禁止 `MAX_TOOL_ITERATIONS` /
  `ToolIterationsExhausted` / `tool_iterations_exhausted` 字面量再现

## 边界

### 允许修改
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/lib.rs（LoopError 再导出面如需）
- crates/shadow-core/src/subagent/**（若子代理循环复用同一常量需同步去帽）
- crates/shadow-cli/src/**（run 失败判定核对、interactive/run/rpc 装配点、config 键读取）
- crates/shadow-sdk/src/**（错误面引用耗尽变体则同步）
- specs/shadow-038-m1r3-core-loop-semantics.spec.md
- specs/shadow-044-m1r4-core-loop.spec.md
- specs/shadow-099-m3-role-alternation-after-failure.spec.md
- specs/shadow-107-m3-placeholder-dedup-any-assistant.spec.md

### 禁止做
- 不重新引入任何形式的工具轮次计数上限（常量、配置键、环境变量均不允许）
- 不改变 `Cancelled` / provider 错误 / 空响应路径的既有事件与占位注入语义（099/037 纪律不动）
- 不改变会话 JSONL 既有事件 schema 字段
- 不在本合约内改动模型上下文窗口/最大输出参数（shadow-144 承载）
- 不改变显式 opt-in 超时的可区分语义（`TimedOut` 错误与 `interrupted` 事件）

## 完成条件

### Rule: unbounded-loop — 主循环无轮次上限

场景: 超过旧帽值的工具迭代持续执行（critical）
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    层级: 单元
  假设 脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本
  当 `run_turn` 运行至终局
  那么 全部工具调用被执行、无 `tool_iterations_exhausted` 错误事件且以正常文本结束

场景: 生产段无迭代硬帽残留
  测试:
    过滤: test_no_tool_iteration_ceiling_artifacts
    层级: 单元
  当 对 agent 模块生产代码段做结构检查
  那么 不存在 `MAX_TOOL_ITERATIONS` 常量、`ToolIterationsExhausted` 变体与
    `"tool_iterations_exhausted"` 字面量

### Rule: turn-timeout-opt-in — 整轮超时默认关闭

场景: 默认构造无整轮超时（critical）
  标签: critical
  测试:
    过滤: test_default_agent_loop_has_no_turn_timeout
    层级: 单元
  假设 `AgentLoop::new` 默认构造且 provider phase 持续缓慢流式
  当 检查 `turn_timeout` 并运行超过旧默认时长（2 分钟语义等价物）的 turn
  那么 `turn_timeout` 为 `None` 且 turn 不被整轮墙钟终止

场景: 显式 opt-in 超时仍生效
  测试:
    过滤: test_turn_timeout_covers_tool_execution
    层级: 单元
  假设 `with_turn_timeout(100ms)` 且脚本化 provider 每 phase 返回耗时 200ms 的慢工具调用
  当 运行一个 turn
  那么 turn 以 `TimedOut` 结束且事件流含错误事件

场景: config 键启用整轮超时
  测试:
    过滤: test_agent_turn_timeout_secs_wiring
    层级: 单元
  假设 配置 `[agent] turn_timeout_secs = 1`
  当 CLI 装配点构建 AgentLoop
  那么 `turn_timeout` 为 `Some(1s)`；未设置该键时为 `None`

场景: config 键非法值启动报错
  测试:
    过滤: test_invalid_model_limit_values_rejected
    层级: 单元
  假设 配置 `[agent] turn_timeout_secs = "abc"` 或负数
  当 启动加载配置
  那么 报错退出且消息含键名，不静默忽略

## 排除范围

- 模型上下文窗口/最大输出配置化（shadow-144 承载）
- 流空闲超时语义（provider 层 `with_idle_timeout` 不动，合约 091）
- 子代理自身预算语义（RESULT_TOKEN_CAP 等数据预算非轮次计数，不动）
