spec: task
name: "shadow-137-m4-reasoning-persistence"
inherits: project
tags: [m4, fix, protocol, core, cli, reasoning, correctness]
depends:
  - shadow-136-m4-deepseek-reasoning-replay
estimate: 1d
---

## 意图

136 评审（70cb567）头号发现：`reconstruct_messages`（run.rs:293）从会话事件重建历史时，
事件词汇表（shadow-protocol 15 个 EventKind 变体）没有 `reasoning_content` 载体——resume/fork
后历史 assistant 工具消息丢该字段，DeepSeek 官方契约要求「后续所有 user 交互轮次必须回传」，
思考模式 + 曾有工具轮的会话 resume 后继续用工具即 400。136 只修了进程内链路；本合约补持久化
链路：事件词汇扩展 + 会话版本化 + 重建侧还原，三段闭环。

## 已定决策

- **事件词汇**：`EventKind` 新增 `ReasoningDelta { text: String }`（serde internally-tagged，
  wire 形如 `{"type":"reasoning_delta","text":...}`，snake_case 与既有变体一致）——加性演进，
  既有变体与字段语义零改动
- **会话版本 1→2**：`CURRENT_SESSION_VERSION` 2；`versioning.rs` 登记 Session v2 破坏性变更
  （加性事件，无数据迁移）；`migrate_header` 增 1→2 恒等步（header 内容不变，仅版本归一）——
  旧二进制读新文件得干净 VersionTooNew 而非 Corrupt（034 纪律同 CLI v2 先例）
- **core 发射**：`run_provider_phase` 的 Reasoning chunk 臂同步发射 `ReasoningDelta` 事件
  （TextDelta 同构：seq/ts/turn_id 齐备），发射顺序天然先于同 phase 的 TextDelta/ToolCall
- **重建还原**：`reconstruct_messages` 新增 `ReasoningDelta` 臂——按序累积进 pending assistant
  段；flush 时仅当该段有工具调用且累积非空才附加 `reasoning_content`（镜像 core 附加规则，
  纯文本轮不附加）；UserPrompt/flush 边界重置累积器——resume/fork 后 wire 前缀与原会话逐字节一致
- **消费端忽略**：TUI 渲染/audit 投影/server 转发等对 `ReasoningDelta` 新变体显式忽略臂
  （编译穷尽性强制全点位覆盖）；思维链仍不上屏（UI 可见性仍属后续合约）；
  `docs/protocol/protocol.md` 增补事件文档

## 边界

### 允许修改
- crates/shadow-protocol/src/**（EventKind 变体 + CURRENT_SESSION_VERSION）
- crates/shadow-contract/src/versioning.rs、crates/shadow-contract/src/migration.rs
  （Session v2 登记 + 1→2 恒等迁移）
- crates/shadow-core/src/agent/mod.rs（ReasoningDelta 发射）
- crates/shadow-cli/src/run.rs（reconstruct_messages 还原）
- crates/shadow-tui/src/**、crates/shadow-audit/src/**、crates/shadow-server/src/**（仅新变体
  忽略臂/透传，机械必改）
- docs/protocol/protocol.md（加性事件文档）
- specs/shadow-137-*.spec.md（本合约自身）

### 禁止做
- 不允许改既有事件变体的字段语义或 wire 形状（纯加性）
- 不允许让 TUI 渲染 reasoning（UI 可见性不属本合约）
- 不允许动 135/136 已定语义（effort 接线、能力位门控、进程内附加规则原样）
- 不允许在无工具调用的 assistant 段附加 reasoning_content（镜像 core 规则）
- 不允许用 unwrap()/todo!()

## 完成条件

### Rule: reasoning-persistence — 事件持久化与重建还原
场景: 工具轮思维链跨 resume 还原
  测试: test_reasoning_delta_round_trips_to_reconstructed_message
  假设 事件序列含 UserPrompt 后两条 ReasoningDelta 与 ToolCall/ToolResult
  当 reconstruct_messages 重建
  那么 assistant 工具消息的 reasoning_content 为按序拼接文本

场景: 纯文本轮重建不附加
  测试: test_reconstructed_plain_round_omits_reasoning
  假设 事件序列为 ReasoningDelta 后仅 TextDelta 无工具调用
  当 reconstruct_messages 重建
  那么 assistant 消息不带 reasoning_content 键

场景: core 同步发射事件
  测试: test_core_emits_reasoning_delta_events
  假设 provider 流含两个 Reasoning chunk 与工具调用
  当 core 跑完该 phase
  那么 事件流含两条 ReasoningDelta 且文本逐帧对应、先于 ToolCall 事件

### Rule: session-version-2 — 会话版本化
场景: v2 登记且 v1 会话照常加载
  测试: test_session_version_two_registered_and_v1_loads
  假设 CURRENT_SESSION_VERSION 为 2 且 versioning 登记 Session v2
  当 加载 v1 header 的会话文件
  那么 迁移归一为 v2 且事件保全

### Rule: consumers-ignore — 消费端显式忽略
场景: TUI 应用该事件无副作用
  测试: test_tui_ignores_reasoning_delta
  假设 渲染模型 apply 一条 ReasoningDelta
  当 渲染两帧
  那么 无 panic 且输出与不含该事件的基线逐字节一致
