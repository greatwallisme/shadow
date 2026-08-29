spec: task
name: "shadow-155-m4-session-log-delta-consolidation"
inherits: project
tags: [m4, review-fix, protocol, rollout, cli, tui]
depends:
  - shadow-137-m4-reasoning-persistence
  - shadow-149-m4-tui-live-event-bus
  - shadow-150-m4-token-usage-truthfulness
estimate: 2d
---

## 意图

处置用户实测 finding（2026-08-24）：session JSONL 中一次思考被逐 delta 拆成
上万行——样例会话 01a02e4e 共 15,074 行，reasoning_delta 12,920 行 +
text_delta 2,026 行，占 99.1%，日志失去可读性且体积膨胀。根因是持久化边界
把 run_turn 返回的原始事件列表原样 append_batch，而事件词汇表只有流式增量
形态（TextDelta/ReasoningDelta）、没有完整内容形态。参考项目已实证（2026-08-24）：
codex rollout 以 `RolloutItem::ResponseItem` 记录承载会话（item 级、零 delta），
pi session 以 `MessageEntry` 等 type 条目承载——两家都是「一次思考一条记录、
一条答复一条记录」，没有任何一家逐 delta 落盘。本合约在持久化边界加
「合并投影」：落盘前把相邻同源 delta 合并为单行完整内容事件；live 流（149
总线/TUI 实时渲染）零改动；token 明细已由 150 的 turn_usage 行承载（hit/
miss/completion 三真值），本合约以验收场景钉住其在合并后仍保真。

## 已定决策

- 新增两个合并事件种类（additive）：`EventKind::ReasoningText { text }`
  （type_name `"reasoning_text"`）与 `EventKind::AssistantText { index,
  text }`（`"assistant_text"`），语义为「该块完整文本一次给全」，仅出现在
  持久化文件与回放读取面；live 流仍发 delta 形态
<!-- lint-ack: observable-decision-coverage — 由 roundtrip 与回放等价场景覆盖 -->
- 合并规则单源：shadow-protocol 新增纯函数
  `consolidate_deltas(events: &[Event]) -> Vec<Event>`——严格相邻的同 kind
  且同 index 的 TextDelta 合并、严格相邻的 ReasoningDelta 合并（拼接保序）；
  任一其它事件（含 kind 或 index 变化）切断合并段；合并事件取段首事件的
  ts 与 turn_id，seq 交给 store.append_batch 既有重排机制分配
<!-- lint-ack: decision-coverage — 由切断/退化/透传三场景覆盖 -->
- 落盘单点：`Store::append_batch` 入口对整批调用 consolidate_deltas 后再
  落盘（run / interactive / rpc / serve / subagent child 全部持久化路径经
  此一点自动覆盖，无需逐调用点包裹）；`append` 单事件路径透传不变
- 版本 bump：CURRENT_SESSION_VERSION 5→6（protocol lib.rs；起草时写 4→5，
  但 169 已占 v5——permission_request text 字段，实现按实际占用顺延）；migration 的
  session_migrations 注册 v6 additive 步、versioning 注册表同步登记并钉
  字面量 6（134-136 教训：勿随 CURRENT 常量走）；contract 断言字面量随迁；
  新写入端落 v6 头，旧读取端遇 v6 以 VersionTooNew 明确拒绝，新读取端读
  v5 及更早旧文件零迁移直过
<!-- lint-ack: observable-decision-coverage — 由版本登记场景覆盖 -->
- 双形态读取兼容：凡 match EventKind 的消费家族必须同时处理 delta 形态
  （旧会话文件）与合并形态（新会话文件）——家族全表：cli run.rs
  （reconstruct_messages）、cli interactive.rs（resume 种子路径）、core
  agent/mod.rs、core subagent、sdk harness、server lib、tui render reducer
<!-- lint-ack: universal-claim — 由旧文件恢复与混合重建两场景覆盖 -->
- TUI 回放渲染：reducer 对 ReasoningText 直接整块入 dim 时间线（137 形态
  不变）、AssistantText 直接入 markdown 正文块（131 形态不变），与对应
  delta 序列累积后的渲染结果等价
- 目标形态定稿资产：specs/assets/shadow-155-session-record-sample.jsonl——
  合并后会话文件的逐字段样例（头 + user_prompt/turn_started/reasoning_text/
  assistant_text/tool_call/tool_result/turn_usage/assistant_text 各一行），
  实现后的脚本化会话落盘结果必须与该形态逐 kind 一致；token 明细行
  （hit/miss/completion 三真值）位于每回合尾部，人眼可直接读
- 受影响既有断言随语义机械更新（099 先例）：core 「deltas persist verbatim」
  测试改为断言合并形态；spec 137 的逐 delta 持久化表述、spec 150 的
  CURRENT_SESSION_VERSION=4 断言原地修订

## 边界

### 允许修改
- crates/shadow-protocol/src/event.rs
- crates/shadow-protocol/src/lib.rs
- crates/shadow-rollout/src/store.rs
- crates/shadow-contract/src/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/subagent/**
- crates/shadow-tui/src/render/mod.rs
- crates/shadow-sdk/src/harness.rs
- crates/shadow-server/src/lib.rs
- specs/shadow-137-m4-reasoning-persistence.spec.md
- specs/shadow-150-m4-token-usage-truthfulness.spec.md

### 禁止做
- 不改 run_turn 广播/返回的 live delta 流——149 总线契约与 TUI 实时渲染
  面零改动，合并仅发生在持久化投影单点
- 不删除 TextDelta / ReasoningDelta 事件词汇（live 流与旧文件兼容依赖）
- 禁止半完成形态：消费家族七个装配点中任何一处只处理新形态或只处理旧
  形态——双形态处理必须成对出现在同一变更
- 不物理重写既有会话文件（迁移只做读取兼容登记，历史文件原样保留）
- 不引入 JSONL 行以外的编码或压缩形态
- 不为「回合中途崩溃丢当回合增量」恢复逐 delta 落盘——该窗口语义与现状一致，
  合并投影不改变崩溃面
- 不动 audit redaction 投影面（新种类经既有 catch-all 通道，不在 sanitize
  自建清单）

## 排除范围

- per-tool-call 级用量细分（用量粒度维持 turn_usage 一行一回合一一150 已定）
- 会话导出 / share 面格式改造
- WebUI/server 对会话内容的呈现方式
- 旧会话文件的批量转置/瘦身工具

## 完成条件

### Rule: consolidation-projection — 合并投影规则

场景: 思考流合并为单行（critical）
  标签: critical
  测试:
    过滤: test_consolidate_reasoning_deltas_single_line
    层级: 单元
  假设 待合并的三条思考增量文本为 "The"、" user"、" asks"
  当 consolidate_deltas 合并该批次
  那么 输出恰一条 ReasoningText 且 text 为三条增量按序直拼（The user asks，拼接保序）

场景: 助手文本按分支合并为单行（critical）
  标签: critical
  测试:
    过滤: test_consolidate_text_deltas_single_line
    层级: 单元
  假设 同一分支的三条文本增量依次为 "你好"、"，"、"世界" 且 index 均为 0
  当 consolidate_deltas 合并该批次
  那么 输出恰一条 AssistantText 且 index=0、text 为三段按序直拼（你好，世界，无分隔符）

场景: 工具调用切断合并段
  测试:
    过滤: test_consolidate_tool_call_breaks_run
    层级: 单元
  假设 批次按序含以下事件:
    | 顺序 | 事件种类   | index | 文本 |
    | 1    | TextDelta  | 0     | a    |
    | 2    | ToolCall   |       |      |
    | 3    | TextDelta  | 0     | b    |
  当 consolidate_deltas 合并该批次
  那么 输出三行且顺序为文本 a / 工具调用 / 文本 b，两段文本各自成行不跨工具拼接

场景: 分支 index 变化切断
  测试:
    过滤: test_consolidate_index_change_breaks_run
    层级: 单元
  假设 批次按序含以下事件:
    | 顺序 | 事件种类  | index | 文本 |
    | 1    | TextDelta | 0     | a    |
    | 2    | TextDelta | 1     | b    |
  当 consolidate_deltas 合并该批次
  那么 输出两行且各自保留原 index 与原文本

场景: 单条 delta 退化为单行
  测试:
    过滤: test_consolidate_single_delta_passthrough_shape
    层级: 单元
  假设 批次仅含一条文本为 x 的思考增量
  当 consolidate_deltas 合并该批次
  那么 输出恰一条等文思考行且无其它事件

场景: 纯工具回合透传不变
  测试:
    过滤: test_consolidate_non_delta_batch_untouched
    层级: 单元
  当 consolidate_deltas 处理不含任何 delta 的批次（如 [ToolCall]）
  那么 输出与原批次逐事件相等（不产生空合并行）

场景: turn_usage 行保真
  测试:
    过滤: test_consolidate_preserves_turn_usage_line
    层级: 单元
  当 consolidate_deltas 处理含 TurnUsage{7,3,5} 的混合批次
  那么 输出恰一条 turn_usage 行且三字段与原批次相等（150 真值不被合并吞掉）

### Rule: persistence-single-point — 落盘单点与行数收敛

场景: append_batch 落盘合并形态（critical）
  标签: critical
  测试:
    过滤: test_append_batch_persists_consolidated_events
    层级: 集成
  当 向临时 store append_batch 六条 delta（三条 reasoning + 三条 text 同支）
  那么 读回恰两条事件（一条 reasoning_text、一条 assistant_text）且会话
  文件恰两数据行

场景: 合并后 seq 连续
  测试:
    过滤: test_consolidated_events_seq_continuous
    层级: 集成
  当 上例落盘后读回
  那么 两条事件 seq 按 append_batch 既有机制连续分配

场景: 落盘单点结构守卫
  测试:
    过滤: test_store_append_path_consolidates_structural
    层级: 守卫
  假设 crates/shadow-rollout/src/store.rs 生产段源码
  当 扫描 append_batch 函数体
  那么 存在对 consolidate_deltas 的调用（绕过投影的直接落盘形态不存在）

场景: live 流保持 delta 形态守卫
  测试:
    过滤: test_agent_live_stream_still_emits_deltas_structural
    层级: 守卫
  假设 crates/shadow-core/src/agent/mod.rs 生产段源码
  当 扫描回合驱动的事件构造
  那么 ReasoningDelta 与 TextDelta 的构造点仍在（live 流未改合并形态，
  禁止「删 live 发合并」的半完成实现）

### Rule: dual-form-compat — 双形态读取兼容与回放

场景: 旧 delta 文件恢复不回归（critical）
  标签: critical
  测试:
    过滤: test_resume_v4_delta_file_reconstructs_messages
    层级: 集成
  假设 手工构造 v4 头 + 逐 delta 事件的会话文件
  当 resume 读取并重建消息
  那么 助手文本与思考内容各恰一段、内容与 delta 拼接一致（旧形态直过）

场景: 混合形态文件重建不重复
  测试:
    过滤: test_reconstruct_mixed_delta_and_consolidated
    层级: 单元
  当 reconstruct_messages 处理 delta 形态与合并形态交错的历史
  那么 助手文本与思考各恰一次、无重复无丢失（双形态成对处理的回归钉）

场景: TUI 回放渲染等价
  测试:
    过滤: test_tui_replay_consolidated_equals_delta_stream
    层级: 单元
  当 Model 分别应用三条 ReasoningDelta 与一条等文 ReasoningText（text 分支
  同理对比 AssistantText）
  那么 两组渲染行完全相等（dim 块与 markdown 形态不变，仅事件形态不同）

场景: 落盘结果与目标形态资产一致
  测试:
    过滤: test_session_file_matches_record_sample_asset
    层级: 集成
  当 驱动含一轮完整交互的脚本化会话并读回文件
  那么 各行 kind 序列与 specs/assets/shadow-155-session-record-sample.jsonl
  的形态一一对应（思考单行、答复按支单行、工具对相邻、回合尾用量行）

场景: 万级 delta 流规模收敛
  测试:
    过滤: test_consolidate_scales_thousand_deltas_to_single_line
    层级: 单元
  当 单层一千条同源思考增量经合并投影
  那么 输出恰一条事件（行数从 O(delta) 收敛为 O(块)，复现用户万五行会话形态）

场景: 合并投影幂等
  测试:
    过滤: test_consolidate_idempotent
    层级: 单元
  当 对合并输出再次执行 consolidate_deltas
  那么 二次输出与一次输出逐事件相等（防双重合并回归）

场景: 落盘物理行形状
  测试:
    过滤: test_consolidated_jsonl_physical_line_shape
    层级: 单元
  当 读回一条合并事件并检查其 JSONL 原文
  那么 单行 JSON 依次含 seq、ts、turn_id 三字段与 kind 对象，种类名为
  reasoning_text 且文本字段为合并全文（snake_case 命名、整行无裸换行）

场景: 新种类 roundtrip 与版本登记（critical）
  标签: critical
  测试:
    过滤: test_session_version6_registration_and_roundtrip
    层级: 单元
  当 读取版本常量、migration 注册表与新种类 serde 形态
  那么 CURRENT_SESSION_VERSION 为 6、session_migrations 含 v6 additive 步、
  versioning 注册表钉字面量 6、两类事件以 snake_case 种类名 roundtrip，
  且合成 v7 头以 VersionTooNew 拒绝（保护语义非静默跳过）
