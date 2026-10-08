spec: task
name: "shadow-117-m3-compaction-counter-seeding"
inherits: project
tags: [m3, review-fix, core, class-level, lifecycle, done]
depends: [shadow-106-m3-compaction-event-identity]
estimate: 0.5d
---

## 意图

处置 M3 八轮评审 finding：**compact_counter 未种子化**——`set_turn_counter`（agent/mod.rs:601）只种子化 turn_counter，`compact_counter`（113/193/595）恒从 0 起——resume 会话（含先前压缩事件）后首个自动/微压缩轮产生 `turn_id="compact-1"`，与 resume 前会话既有的 compact-1 事件同 id——与 turn_counter 的种子化纪律不对称（run.rs:580、interactive.rs:87 均只调 set_turn_counter）。

事实链：`compaction_turn_id()`（595-596）用 `compact_counter`；resume 路径只 `set_turn_counter(loaded.last_turn)`——无对应 compact 计数器恢复；`compact-*` id 家族（075/106）在 resume 会话中与历史事件冲突。

**生命周期维（R8 反思强制前置③）**：id 家族（106 已实现）的生命周期 = 创建 + **恢复（resume 种子化）**——计数器与 turn_counter 同构，种子化必须成对。

## 已定决策

- **种子化成对**：新增 `set_compact_counter(&mut self, counter: usize)`（与 `set_turn_counter` 同构）；resume 装配点（run.rs、interactive.rs resume 分支）在 `set_turn_counter` 旁调用——种子值从会话事件推导（最后一个 `compact-N` 事件的 N，无则 0）。
- **推导单源**：新增共享辅助（core：`compaction::last_compact_index(&[Event]) -> usize`）——从事件流最后一个 `compact-` 前缀 turn_id 提取 N；`compact-` 后非数字后缀（如 "compact-x"）忽略不计；无匹配返回 0；CLI resume 路径与 SDK 装配共用，不手写解析。
- **结构守卫（反向实现捕获）**：断言 `set_compact_counter` 存在、`compaction_turn_id` 用该计数器、resume 路径同时调用两个 setter——撤掉种子化测试必须红。
- **零回归纪律**：106 既有场景原样通过——`test_auto_compaction_event_identity`、`test_micro_compaction_event_reason_time`、`test_compact_session_manual_reason_unchanged`（同会话内连续不冲突语义不变）。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（set_compact_counter + 测试）
- crates/shadow-core/src/compaction/mod.rs（last_compact_index 辅助 + 测试）
- crates/shadow-cli/src/run.rs、interactive.rs（resume 路径种子化）

### 禁止做
- 不允许 resume 会话后产生与历史事件重复的 compact-N id（种子化即完成条件）
- 不允许在手写解析 compact-N（推导单源）
- 不允许改动 `set_turn_counter` 语义（种子化成对，不改既有）

## 完成条件

场景: resume 会话 compact 计数器种子化（critical）
  测试:
    过滤: test_resume_seeds_compact_counter
    层级: 单元
  假设 会话事件含 turn_id="compact-3"（历史压缩轮）
  当 重建 AgentLoop 并恢复会话（set_compact_counter 由推导辅助调用）
  那么 下一自动压缩轮 turn_id 为 "compact-4"（不重复历史 id）

场景: 推导辅助单源
  测试:
    过滤: test_last_compact_index_extracts
    层级: 单元
  当 事件流含 compact-1/compact-3/turn-7
  那么 last_compact_index 返回 3
  并且 无 compact 事件时返回 0

场景: 结构守卫
  测试:
    过滤: test_compact_counter_seeding_guard
    层级: 守卫
  当 检查 resume 装配路径源码（既有场景 `test_auto_compaction_event_identity`、`test_micro_compaction_event_reason_time`、`test_compact_session_manual_reason_unchanged` 原样通过）
  那么 set_turn_counter 与 set_compact_counter 成对调用

场景: 无历史压缩事件时计数器从 0（异常路径）
  测试:
    过滤: test_compact_counter_zero_without_history
    层级: 单元
  假设 会话事件无 compact- 前缀 turn_id
  当 推导辅助 last_compact_index 运行
  那么 返回 0（下一压缩轮为 compact-1）

<!-- lint-ack: verification-metadata-suggestion — 推导辅助与结构守卫由事件夹具/源码断言计算验证，无需人工审核 -->
<!-- lint-ack: precedence-fallback-coverage — 「种子化经推导辅助单源」由推导与守卫两场景断言，解析细节即场景主题 -->
