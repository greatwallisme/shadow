spec: task
name: "shadow-044-m1r4-core-loop"
inherits: project
tags: [m1, review-fix, correctness, done]
depends: [shadow-002-core-loop, shadow-038-m1r3-core-loop-semantics]
estimate: 2d
---
## 意图

处置 M1 第四轮评审发现的核心循环语义缺陷（VER-1/2/A4/A5/A7/K9/30/4，全部 CONFIRMED）。核心问题：`mark_sent()`
在工具结果产生前冻结 assistant_tool_calls 消息，整轮超时中途丢弃 `drive_turn` 后对话为 `[user, assistant(2 tool_calls 无 tool 消息)]`
冻结态 → 下轮请求发 2 tool_calls 但 0 tool 消息 → provider 400，且 `try_mutate_message` 因冻结拒绝，会话永久不可恢复；
`restore_messages` 不推进 `sent_count` 使恢复的已发送消息可变，破坏 005 不可变边界与字节稳定前缀；流空闲超时事件误标
`kind="provider"`；`TurnStarted.provider` 硬编码占位符 `"provider"`；`try_mutate_message` 按位置非角色判定且零生产调用者；
`steer` 注入消息不产生事件致 resume 丢消息。修复后超时产生可区分的终端事件与错误返回，恢复会话保持不可变边界与字节稳定前缀。

> 修订（2026-08-23，用户需求变更）：本合约原含「迭代耗尽为可区分失败」语义
> （`LoopError::ToolIterationsExhausted` + `tool_iterations_exhausted` 事件），
> 已随工具迭代硬帽机制整体删除（修复合约 shadow-143）——主循环不设工具轮次上限，
> 防无限循环物理边界为上下文窗口 + auto-compaction（pi / codex / claude-code 三家
> 参考实现实证均无轮次上限）。相关决策与场景由 no-iteration-ceiling 规则取代。

## 已定决策

- 冻结时点后移：`mark_sent()` 在工具结果全部回填后再调用（或新增超时恢复路径重建消息），确保中途超时不留下
  无 tool 消息的冻结 tool_calls
- `restore_messages` 推进冻结边界：恢复的已发送 assistant 消息立即冻结（`sent_count` 恢复为已发送条数）
- 无迭代耗尽语义（2026-08-23 需求变更，由 shadow-143 落地）：主循环不设工具轮次上限；
  `LoopError::ToolIterationsExhausted` 变体与 `tool_iterations_exhausted` 事件发射删除；
  run 模式失败判定仅来自其余可区分错误（provider 错误 / 整轮超时 / 空响应）
<!-- lint-ack: decision-coverage — 该决策由 no-iteration-ceiling 规则场景 test_tool_iterations_unbounded_beyond_legacy_cap 与 test_no_tool_iteration_ceiling_artifacts 覆盖，中文关键词未被 matcher 识别 -->
- 流空闲超时事件 kind 用 `"timeout"`（与整轮 `"interrupted"` 对齐），不再误标 `"provider"`
- `TurnStarted.provider` 取自真实 provider 标识：Provider trait 新增 `name()`，AgentLoop 记录实际适配器名
- `MessageStore::try_mutate` 角色约束：仅允许变更未发送的 assistant 消息（user/tool 一律拒绝）；保留零调用者现状则移除死 API
- `steer` 注入产生对应 `EventKind::Steer` 事件进入事件流，resume 可重建

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/context/mod.rs
- crates/shadow-provider/src/provider.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-protocol/src/event.rs

### 禁止做
- 不引入无界事件流/无界重试
- 不改变会话 JSONL 的既有事件顺序约定
- 不让超时错误静默吞没（必须产生可观测终端事件）

## 完成条件

### Rule: freeze-after-tool-results — 工具结果回填后才冻结

场景: 整轮超时后对话可恢复（critical）
  标签: critical
  测试:
    过滤: test_timeout_mid_execute_leaves_recoverable_store
    层级: 集成
  假设 整轮超时在 `mark_sent()` 后的工具执行中途触发
  当 检查 MessageStore 状态
  那么 不存在"冻结 assistant_tool_calls 且零 tool 消息"状态，或存在重建路径使下轮请求合法

场景: 已发送 assistant 消息不可变
  测试:
    过滤: test_sent_assistant_immutable_after_mark_sent
    层级: 单元
  当 对已 mark_sent 的 assistant 消息调用 try_mutate
  那么 返回 `SentMessageImmutable`

### Rule: resume-freeze-boundary — 恢复会话保持冻结边界

场景: 恢复的已发送消息被冻结（critical）
  标签: critical
  测试:
    过滤: test_restored_sent_assistant_immutable
    层级: 集成
  假设 `restore_messages` 载入含已发送 assistant 消息的历史
  当 立即对恢复的 assistant 消息调用 try_mutate
  那么 返回 `SentMessageImmutable`

### Rule: no-iteration-ceiling — 主循环无工具轮次上限

场景: 持续工具调用不受轮次上限终止（critical）
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    层级: 单元
  假设 脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本
  当 `run_turn` 运行至终局
  那么 全部工具调用被执行、无 `tool_iterations_exhausted` 错误事件且以正常文本结束

场景: 生产段无迭代耗尽残留
  测试:
    过滤: test_no_tool_iteration_ceiling_artifacts
    层级: 单元
  当 检查 agent 模块生产代码段
  那么 不存在 `MAX_TOOL_ITERATIONS` 常量、`ToolIterationsExhausted` 变体与
    `tool_iterations_exhausted` 字面量

### Rule: timeout-kind-consistent — 超时事件标签一致

场景: 流空闲超时事件 kind 为 timeout
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    层级: 集成
  假设 provider 流空闲超过 stream_idle
  当 记录终端事件
  那么 事件 kind 为 `timeout`（或整轮统一的 `interrupted`），非 `provider`

场景: 整轮超时事件 kind 为 interrupted
  测试:
    过滤: test_whole_turn_timeout_kind_is_interrupted
    层级: 集成
  当 整轮超时触发
  那么 事件 kind 为 `interrupted`

### Rule: provider-identity — TurnStarted 携带真实 provider 名

场景: TurnStarted.provider 为真实适配器名（critical）
  标签: critical
  测试:
    过滤: test_turn_started_provider_is_real_adapter
    层级: 集成
  假设 分别用 deepseek/openai/anthropic provider 运行
  当 检查每个 turn 的首事件
  那么 `provider` 字段分别为对应适配器名，非占位符 `"provider"`

### Rule: steer-eventized — steer 注入可观测

场景: steer 产生事件且可重建
  测试:
    过滤: test_steer_emits_event_and_reconstructs
    层级: 集成
  当 调用 steer 注入一条系统指令
  那么 事件流出现 `Steer` 事件，且按事件重建的消息序列包含该指令

## 排除范围

- compaction 后 warm-up 的稳态命中率排除逻辑（合约 051 覆盖）
- 会话 JSONL 版本迁移（合约 034 覆盖）