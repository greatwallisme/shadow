spec: task
name: "shadow-038-m1r3-core-loop-semantics"
inherits: project
tags: [m1, review-fix, core-loop]
depends: [shadow-002-core-loop]
estimate: 1d
---
## 意图

处置 M1 第三轮评审发现的主循环语义缺陷：`turn_timeout` 只包裹单次 provider phase，工具执行段不在
超时内（10 次迭代最长 ~25 分钟），且 `MAX_TOOL_ITERATIONS` 耗尽后循环静默 break 无任何终止事件；
事件 seq 赋值公式 `events.len() as u64 + 1` 在 agent/mod.rs 手拼 7 处无单源构造器。修复后 per-turn
超时覆盖整轮（含工具执行），迭代耗尽可观测，seq 分配单源化。

## 已定决策

- turn 超时语义：`run_turn` 外层按 turn 计时（覆盖 provider phase 与工具执行段的累计时长），
  单次 phase 超时作为兜底保留；超时后仍产生 `EventKind::Error` 事件
- 迭代耗尽：第 `MAX_TOOL_ITERATIONS` 次迭代后若 provider 仍返回工具调用，产生
  `EventKind::Error`（kind `"tool_iterations_exhausted"`）后终止 turn，不静默 break
- seq 单源：`shadow-protocol` 增加事件流构造器（或 `AgentLoop` 内单一 `next_seq` 助手），
  所有事件构造点经同一分配逻辑；子代理事件重标后 seq 保持连续

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-core/src/subagent/mod.rs

### 禁止做
- 不改变现有事件 schema 字段（seq/turn_id 语义不变）
- 不把默认 turn 超时值从 2 分钟改成其他值
- 不在超时路径吞掉已产生的事件

## 完成条件

### Rule: turn-timeout-covers-tools — 超时覆盖整轮

场景: 工具执行计入 turn 超时（critical）
  标签: critical
  测试:
    过滤: test_turn_timeout_covers_tool_execution
    层级: 单元
  假设 turn_timeout 为 100ms 且脚本化 provider 每 phase 立即返回一个耗时 200ms 的慢工具调用
  当 运行一个 turn
  那么 turn 在 100ms 内以 `TimedOut` 结束且事件流含错误事件

场景: 单次 phase 超时兜底保留
  测试:
    过滤: test_phase_timeout_still_applies
    层级: 单元
  假设 turn_timeout 为 1s 且 provider phase 挂起超过 stream_idle
  当 运行一个 turn
  那么 turn 以 `TimedOut` 结束

### Rule: iteration-exhaustion-observable — 迭代耗尽可观测

场景: 迭代耗尽产生终止事件（critical）
  标签: critical
  测试:
    过滤: test_tool_iteration_exhaustion_emits_terminal_event
    层级: 单元
  假设 脚本化 provider 每次 phase 都返回新的工具调用
  当 运行一个 turn 达到 `MAX_TOOL_ITERATIONS` 次
  那么 事件流出现 kind 为 `tool_iterations_exhausted` 的错误事件且 turn 终止

场景: 正常文本结束不受影响
  测试:
    过滤: test_text_turn_terminates_normally
    层级: 单元
  假设 脚本化 provider 首次 phase 即返回纯文本
  当 运行一个 turn
  那么 turn 正常结束且不出现耗尽错误事件

### Rule: event-seq-single-source — seq 单源分配

场景: 全部事件经单源构造器分配 seq
  测试:
    过滤: test_event_seq_single_source
    层级: 单元
  假设 一个 turn 产生 TurnStarted、TextDelta、ToolResult 混合事件
  当 检查事件流
  那么 每个事件的 seq 严格等于前一个 seq 加一且无跳号

场景: 子代理事件重标后 seq 连续
  测试:
    过滤: test_drained_subagent_events_seq_contiguous
    层级: 单元
  假设 子代理 drain 出的事件已带旧 seq 与旧 turn_id
  当 汇入父 turn 事件流
  那么 重标后所有事件的 turn_id 为父 turn 且 seq 与父流连续

## 排除范围

- compaction 事件流的 seq 语义（合约 027 覆盖）
- cancel/reset 的 epoch 语义（保持现状）
