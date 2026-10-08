spec: task
name: "shadow-137-m4-reasoning-persistence"
inherits: project
tags: [m4, fix, protocol, core, cli, tui, reasoning, correctness, done]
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

2026-08-21 用户决策变更：TUI 可见性并入本合约——原「思维链不上屏 / 消费端忽略」条款由
「TUI 以独立 dim 时间线块渲染 reasoning 流」取代（用户选定形式：全程 dim 内联块，流式追加、
按工具轮分块、结束后保留全文、resume 回放重建）；存活不变量收窄为「思维链永不并入可见文本流」。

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
- **TUI 渲染**（2026-08-21 取代原「消费端忽略/不上屏」；变体形状与折叠机制表述按
  140 评审校正为与实现一致）：`TimelineBlock` 新增
  `Reasoning { source, rendered, closed }` 变体，`OnceLock` 缓存纪律与 `Assistant`
  同构（071）；纯文本行、不经 markdown 渲染器（思维链是原始思考流，markdown 结构化
  会失真）；`Color::Gray` 前景加斜体 `Modifier::ITALIC`（2026-09-21 修订，用户
  findings：原 `palette.dim` 在暗底终端上过淡——思考行加深一档并改斜体；
  `palette.dim` 是共享色（快捷键提示/卡片正文/diff 上下文等 dim 面全体复用），
  本合约只改思考行的绘制样式、不动 dim 调色板字段本身；`ColorMode::None`
  零修饰纪律不变——无色模式同时丢弃前景与斜体修饰）、块首行前缀 `✻ `、
  内容续行两空格缩进——**空白续行渲染
  恰一空行、不带缩进**（2026-09-20 修订：`reasoning_row_texts` 给空白源行产出 `"  "` 缩进
  行是 whitespace-only 行，wrapped Timeline Paragraph 的 WordWrapper（`Wrap { trim: false }`，
  ratatui 0.29 `reflow.rs process_input` 对 whitespace-only 行先推空余行再推空白行）把每条
  whitespace-only 行画成两物理行，`\n\n` 段间空行在屏上翻倍（实机截图逐像素标定：句间
  108px = 3 行距）；空行（无空白字符）渲染恰一物理行，`reasoning_row_texts` 单一源同步
  估算与绘制，140 奇偶纪律不破），`ColorMode::None`
  经既有 `span()` 自动降级无色；流式折叠由**块级 `closed` 标志**控制（无 Model 级
  标志；仅 `blocks.back()` 的打开块可追加）——`ReasoningDelta` 追加进打开块，任何
  其他事件把 back 块置 `closed`，后续 reasoning 另起新块（每工具轮一块，不跨
  ToolCall 合并）；`ReasoningDelta` 与其他非 TextDelta 事件一致先 `flush_text()`
  （050 排序纪律，时间线顺序恒等于事件到达顺序）；空 delta 不开块不出行；长行计入
  `wrapped_height`（052/071 缓存失效纪律不变；140 起缓存持有 `reasoning_row_texts`
  行文本、由估算与绘制共享）
- **存活不变量**：思维链永不并入 `model.text` 归档或 `Assistant.source`（可见文本流零污染）；
  audit 投影 / webui / server 对 `reasoning_delta` 的既有忽略或透传行为原样不动
  （155 修订注：会话落盘面自此把相邻 reasoning_delta 段投影为单行
  `reasoning_text`（见 shadow-155 持久化投影），live 事件流与重建语义
  不变——137 的重建/回放断言在新旧两形态下均成立）
- **文档同步**：`shadow-protocol/src/event.rs` 该变体 doc 注释与 `docs/protocol/protocol.md`
  事件表表述同步改写（wire 形状零变化）
<!-- lint-ack: decision-coverage — 文档表述同步为注释级变更，无行为可测；wire 零变化由 wire 回放重建场景侧面钉死 -->

## 边界

### 允许修改
- crates/shadow-protocol/src/**（EventKind 变体 + CURRENT_SESSION_VERSION + doc 注释同步）
- crates/shadow-contract/src/versioning.rs、crates/shadow-contract/src/migration.rs
  （Session v2 登记 + 1→2 恒等迁移）
- crates/shadow-core/src/agent/mod.rs（ReasoningDelta 发射）
- crates/shadow-cli/src/run.rs（reconstruct_messages 还原）
- crates/shadow-tui/src/**（reasoning 时间线块渲染）、crates/shadow-audit/src/**、
  crates/shadow-server/src/**（audit/server 保持既有忽略臂/透传不动）
- docs/protocol/protocol.md（事件表表述同步）
- specs/shadow-137-*.spec.md（本合约自身）

### 禁止做
- 不允许改既有事件变体的字段语义或 wire 形状（纯加性）
- 不允许把 reasoning 文本并入 `model.text` 归档或 `Assistant.source`（存活不变量）
- 不允许给 reasoning 引入 markdown 渲染或新键盘交互（130 键面冻结不动）
- 不允许动 audit 投影 / webui / server 对 reasoning_delta 的既有行为
- 不允许动 135/136 已定语义（effort 接线、能力位门控、进程内附加规则原样）
- 不允许在无工具调用的 assistant 段附加 reasoning_content（镜像 core 规则）
- 不允许用 unwrap()/todo!()

## 完成条件
<!-- lint-ack: error-path — 渲染投影层无失败路径（合约 010：apply 全函数、畸形载荷降级不 panic）；边界行为由空 delta 不开块与归档不污染场景覆盖 -->

### Rule: reasoning-persistence — 事件持久化与重建还原
场景: 工具轮思维链跨 resume 还原
  测试:
    过滤: test_reasoning_delta_round_trips_to_reconstructed_message
    层级: 单元
  假设 事件序列含 UserPrompt 后两条 ReasoningDelta 与 ToolCall/ToolResult
  当 reconstruct_messages 重建
  那么 assistant 工具消息的 reasoning_content 为按序拼接文本

场景: 纯文本轮重建不附加
  测试:
    过滤: test_reconstructed_plain_round_omits_reasoning
    层级: 单元
  假设 事件序列为 ReasoningDelta 后仅 TextDelta 无工具调用
  当 reconstruct_messages 重建
  那么 assistant 消息不带 reasoning_content 键

场景: core 同步发射事件
  测试:
    过滤: test_core_emits_reasoning_delta_events
    层级: 单元
  假设 provider 流含两个 Reasoning chunk 与工具调用
  当 core 跑完该 phase
  那么 事件流含两条 ReasoningDelta 且文本逐帧对应、先于 ToolCall 事件

### Rule: session-version-2 — 会话版本化
场景: v2 登记且 v1 会话照常加载
  测试:
    过滤: test_session_version_two_registered_and_v1_loads
    层级: 集成
  假设 CURRENT_SESSION_VERSION 为 2 且 versioning 登记 Session v2
  当 加载 v1 header 的会话文件
  那么 迁移归一为 v2 且事件保全

### Rule: tui-reasoning-render — 思考内容上屏（2026-08-21 决策变更）
场景: 思考内容以 Gray 斜体弱化块上屏（2026-09-21 修订，critical）
  标签: critical
  测试:
    过滤: test_tui_renders_reasoning_muted_block
    层级: 单元
  假设 渲染模型依次 apply TurnStarted 与一条 ReasoningDelta
  当 渲染一帧
  那么 时间线新增 `TimelineBlock::Reasoning` 块：首行 `✻ ` 前缀、`Color::Gray` 前景加斜体修饰且文本逐字对应，`ColorMode::None` 下前景与修饰齐落

场景: reasoning 先于正文且顺序保持
  测试:
    过滤: test_tui_reasoning_precedes_assistant_text
    层级: 单元
  假设 ReasoningDelta 先于 TextDelta 到达
  当 渲染一帧
  那么 reasoning 行位于 assistant 正文行之前且两者分属独立块

场景: wire 回放重建渲染
  测试:
    过滤: test_tui_reasoning_wire_roundtrip_renders
    层级: 单元
  假设 从 reasoning_delta 事件 JSON 反序列化出 Event
  当 apply 并渲染一帧
  那么 与直接构造同一事件的渲染结果逐字节一致

场景: 段间空行恰渲染一空行
  测试:
    过滤: test_reasoning_blank_line_renders_one_row
    层级: 单元
  假设 一条 ReasoningDelta 文本两段之间含 `\n\n` 空行
  当 渲染一帧
  那么 两段之间缓冲区中恰有一条全空白物理行（`reasoning_row_texts` 把空白续行产出为
      空行，whitespace-only 行不再进入 wrapped Paragraph——WordWrapper 对其双画）

### Rule: tui-reasoning-integrity — 分块防护与不变量
场景: 跨 ToolCall 的 reasoning 分块不合并
  测试:
    过滤: test_tui_reasoning_split_per_tool_round
    层级: 单元
  假设 事件序为 ReasoningDelta、ToolCall、ReasoningDelta
  当 全部 apply 后检查时间线
  那么 存在两个独立 Reasoning 块且互不拼接

场景: 空 delta 不产生空块
  测试:
    过滤: test_tui_empty_reasoning_delta_no_block
    层级: 单元
  假设 仅 apply 一条空文本 ReasoningDelta
  当 渲染一帧
  那么 时间线为空且输出与不含该事件的基线逐字节一致

场景: 长 reasoning 计入滚动界
  测试:
    过滤: test_tui_reasoning_counts_in_wrapped_height
    层级: 单元
  假设 apply 一条超出一屏宽度的长 reasoning 行
  当 读取 wrapped_height 与 max_scroll
  那么 高度按换行后行数增长且 max_scroll 大于 0

场景: 思维链不污染文本归档
  测试:
    过滤: test_tui_reasoning_never_enters_text_archive
    层级: 单元
  假设 apply 一条 ReasoningDelta 后再 apply TextDelta
  当 读取 `model.text` 归档与 `Assistant.source`
  那么 两者均不含 reasoning 文本（存活不变量保持）
