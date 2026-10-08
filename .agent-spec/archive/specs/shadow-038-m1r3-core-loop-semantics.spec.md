spec: task
name: "shadow-038-m1r3-core-loop-semantics"
inherits: project
tags: [m1, review-fix, core-loop, done]
depends: [shadow-002-core-loop]
estimate: 1d
---
## 意图

处置 M1 第三轮评审发现的主循环语义缺陷：`turn_timeout` 只包裹单次 provider phase，工具执行段不在
超时内，且循环终止缺少可观测终端事件；事件 seq 赋值公式 `events.len() as u64 + 1` 在 agent/mod.rs
手拼 7 处无单源构造器。修复后 per-turn 超时覆盖整轮（含工具执行），seq 分配单源化。

> 修订（2026-08-23，用户需求变更）：本合约原含「迭代耗尽可观测」语义
> （`MAX_TOOL_ITERATIONS` 帽 + `tool_iterations_exhausted` 终止事件），已随工具迭代
> 硬帽机制整体删除（修复合约 shadow-143）——主循环不设工具轮次上限，防无限循环
> 物理边界为上下文窗口 + auto-compaction（pi / codex / claude-code 三家参考实现
> 实证均无轮次上限）。相关决策与场景由 unbounded-tool-iterations 规则取代。

## 已定决策

- turn 超时语义：`run_turn` 外层按 turn 计时（覆盖 provider phase 与工具执行段的累计时长），
  单次 phase 超时作为兜底保留；超时后仍产生 `EventKind::Error` 事件
- 无工具轮次上限（2026-08-23 需求变更，由 shadow-143 落地）：provider 持续返回工具调用时
  主循环持续执行，不设轮次上限、不产生耗尽终止事件；循环退出仅由纯文本终局 / cancel /
  provider 错误 / 显式启用的整轮超时触发
<!-- lint-ack: decision-coverage — 该决策由 unbounded-tool-iterations 规则场景 test_tool_iterations_unbounded_beyond_legacy_cap 覆盖，中文关键词未被 matcher 识别 -->
- seq 单源：`shadow-protocol` 增加事件流构造器（或 `AgentLoop` 内单一 `next_seq` 助手），
  所有事件构造点经同一分配逻辑；子代理事件重标后 seq 保持连续

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-protocol/src/event.rs
- crates/shadow-core/src/subagent/mod.rs

### 禁止做
- 不改变现有事件 schema 字段（seq/turn_id 语义不变）
- 不改变超时机制的可区分语义（`TimedOut` 错误与 `interrupted` 事件；默认启停与取值由 shadow-143 承载）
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

### Rule: unbounded-tool-iterations — 工具迭代无轮次上限

场景: 超过旧帽值的工具迭代持续执行（critical）
  标签: critical
  测试:
    过滤: test_tool_iterations_unbounded_beyond_legacy_cap
    层级: 单元
  假设 脚本化 provider 连续返回超过旧帽值（10）次数的工具调用后返回纯文本
  当 运行一个 turn
  那么 全部工具调用被执行且 turn 以正常文本结束，不出现耗尽终止事件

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
