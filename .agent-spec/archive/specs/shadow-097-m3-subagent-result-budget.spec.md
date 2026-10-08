spec: task
name: "shadow-097-m3-subagent-result-budget"
inherits: project
tags: [m3, review-fix, core, subagent, class-level, done]
depends: [shadow-096-m3-anthropic-tools-wire-translation]
estimate: 2d
---

## 意图

处置 M3 六轮评审确认的 subagent 结果预算两族类级缺陷，均落在
`subagent/mod.rs` 的 `ResultBudget`：

**(1) 同一份文本双重计费 → 有效结果腰斩、>900 token 输出注入父会话为空。**
`run_child`（mod.rs:268-289）先把子代理每轮事件流过
`budget.cap_events(&mut turn_events)`（272 行），再从
`child.messages()` 取**最后一条 assistant 文本**（274-280 行）走
`budget.cap_string(final_text)`（288 行），共用同一 `remaining_chars`
3600 字符预算。而 `final_text` 正是最后一条 assistant 的**已作为 TextDelta
事件计费过的内容**——同一字节被 `take` 两次。故障：子代理产出 4000 字符
（≈1000 token）→ TextDelta 事件吃满 3600 → `cap_string` 把 final 清空 →
父会话 messages 得 `[subagent result] `（空），模型上下文完全丢失。测试
`test_events_and_final_text_share_one_budget`（tests.rs:200-220）把「一半给
deltas、一半给 result」钉为意图——但 events 与 final text 是**同一内容**，
该共享预算语义本身有误。

**(2) 预算无 CJK 加权 → 上限欠收 ~4×。**
`ResultBudget::new`（307 行）`remaining_chars = (1000-100)*CHARS_PER_TOKEN`
= 3600 字符；`take`（312-324 行）按字符数截断，无脚本加权。CJK 子代理输出
1 字符 ≈ 1 token（`estimate_tokens` 语义，compaction/mod.rs:503-518），3600
字符 = 3600 token 注入父上下文，超 026 的 1000-token 帽 3.6×。

本合约把「ResultBudget 对每个父可见字节恰好计费一次 + 按 CJK 加权 token 计
费」固化为类级不变量。

## 已定决策

- **final_text 从已计费事件流派生，而非重复计费**：`run_child` 不再从
  `child.messages()` 二次读取最后一条 assistant 文本走同一预算。改为：预算对
  **事件流**（TextDelta 承载的 assistant 流式文本 + ToolCall 参数 + ToolResult
  + Error）恰好计费一次；`final_text` 从**已被预算截断后的 TextDelta 事件流**
  恢复（重命名为 `capped_final_text`），因此不再单独消耗预算——它是已计费、
  已截断内容的目标面，不重复取字节。
  - 实现：`run_child` 在 cap events 时同时累积「本 turn 所有 TextDelta 文本」，
    末轮结束后以该累计文本作为注入父会话的 final_text（已处于预算内、已截断）。
  - 若某 turn 事件流为空（仅 tool 调用无文本），final_text 回落到子代理 messages
    的最后一条 assistant 文本并经独立预算（见下）计费一次，确保非空结果仍可达。
    （钉定场景：`test_final_text_derived_from_capped_events_not_double_charged`、
    `test_tool_only_turn_final_survives_independent_budget`、`test_result_budget_charges_bytes_once`）
- **独立 fallback 预算**：当 final 不来自事件流（空事件流回退路径），用一个**新
  的、独立的**预算实例计费（不复用已被事件吃掉的 `remaining`），使回退结果也能
  完整到达父会话——覆盖「纯 tool 无文本→最终注入文本」场景，不再因事件已耗尽而
  被误清空。
- **CJK 加权计费**：`ResultBudget` 内部改用 `estimate_tokens`（compaction 导出的
  CJK 加权 token 估算）计算剩余预算，替代 `char_count` 直减。`take`/`cap_events`
  对每段文本：先 `estimate_tokens` 计算 token 消耗，按 `remaining_tokens` 截断到
  字符级近似（拉丁 4 字符/token、CJK 1 字符/token，与 `estimate_tokens` 同源）。
  - 单源：复用 `crate::compaction::estimate_tokens` 与 `truncate_tokens`，不在
    subagent 复制公式（两处写法即漂移）。
    （钉定场景：`test_cjk_result_budget_weighted`、`test_truncation_stays_on_char_boundary`、
    `test_latin_result_budget_unchanged`）
- **语义再定义**：`RESULT_TOKEN_CAP=1000` 仍是「父会话单次注入结果的总 token 帽」，
  但解析为：**事件流各面合计 ≤ 1000 token（含 wrapper 预留）**，final 为事件流
  已计费用的目标面。`test_events_and_final_text_share_one_budget` 场景的意图
  「events+final 不超 1000」在「final 是已计费用的视图」下天然满足（非双计）。
- 零回归纪律：026 既有场景原样通过——`test_result_capped_1000`、
  `test_event_text_capped_to_result_budget`、
  `test_task_runner_caps_and_events`、
  `test_no_parallel_fanout`。凡原断言改为与「单次计费 + CJK 加权」语义一致的等价
  值。`test_error_and_tool_payloads_share_result_budget` 早前已随载荷分账退役（208）；
  `test_tool_call_truncation_never_bypasses_budget` 由 215 二次修订退役——ToolCall
  arguments 不再经过任何裁剪面（记录面全量、注入面仅文本），该守卫的保护对象已不存在

<!-- lint-ack: error-path — 本合约七场景全部是预算超限失败面的钉定（双计清零/超限截断/回退可达/多字节边界），场景即失败路径，无独立 happy path 可言 -->
<!-- lint-ack: decision-coverage — 零回归条引用的测试多属 026 合约自身场景面（由 026 lifecycle 守护）；本合约本地钉定为 026 结果封顶零回归（test_result_capped_1000）与拉丁零回归（test_latin_result_budget_unchanged） -->

## 边界

### 允许修改
- crates/shadow-core/src/subagent/mod.rs（ResultBudget 实现 + run_child 事件流派生
  final + 独立回退预算）
- crates/shadow-core/src/subagent/tests.rs（新守卫 + 原断言按新语义修正）
- crates/shadow-provider/src/anthropic/tests.rs（若夹具形状改动波及 subagent 预算
  测试的可传递引用）

### 禁止做
- 不允许仍从 `child.messages()` 二次读取 final 走**同一**预算（双计费——本合约要
  消除的核心缺陷）
- 不允许用字符数直减替代 CJK 加权 token 计费（在 subagent 复制
  chars/4 公式即半完成形态；必须复用 compaction 的 estimate_tokens）
- 不允许 `take` 截断到非字符边界（多字节字符被切断 → invalid UTF-8 注入父会话）
- 不允许改变 `RESULT_TOKEN_CAP`/`WRAPPER_RESERVE_TOKENS` 常量的数值语义（1000
  token / 预留 100 为 026 契约，仅修正计费口径）
- 不新增依赖
- 不改 subagent 的工具注册 / 权限门 / 生命周期事件（本合约只动结果预算）

## 完成条件

### Rule: single-charge-budget — 每字节恰好计费一次，final 为已计费用的视图

场景: final 来自截断后事件流，不重复计费（critical）
  标签: critical
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    层级: 单元
  假设 一个产出 4000 字符 assistant 文本的子代理（≈1000 token）
  当 run 该子代理并注入 final 到父会话
  那么 注入的 [subagent result] 含完整（或按 1000-token 预算截断的）内容而非空
  并且 事件流 TextDelta 与注入 final 合计 ≤ 1000 token 预算（不双计）

场景: 纯 tool 无文本 → final 独立回退预算可达
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  假设 子代理某轮仅发出 tool 调用、无文本 delta
  当 注入 final（回退路径）
  那么 final 经独立预算仍完整到达（不被同预算先前事件耗尽而清空）

场景: 每字节一次守卫（critical）
  标签: critical
  测试:
    过滤: test_result_budget_charges_bytes_once
    层级: 单元
  当 同一文本先后经 cap_events（其 TextDelta）与 final 注入
  那么 总消耗 ≤ 该文本单次 token 计费（不对同一字节双扣）

场景: 026 结果封顶零回归
  测试:
    过滤: test_result_capped_1000
    层级: 单元
  当 5000 字符拉丁输入经 ResultBudget 处理
  那么 截断到约定 token 帽对应长度（拉丁 4 字符/token 语义不变）

### Rule: cjk-weighted-budget — 预算按 CJK 加权 token 计费

场景: CJK 子代理结果不 4× 欠收（critical）
  标签: critical
  测试:
    过滤: test_cjk_result_budget_weighted
    层级: 单元
  假设 一个产出 3600 汉字（≈3600 token）的子代理
  当 其事件流与 final 经 ResultBudget 处理
  那么 注入父会话的合计 ≤ 1000 token 预算（按 CJK 1 token/字截断）
  而不是 3600 字符全量注入

场景: 拉丁输入预算语义零回归（critical）
  标签: critical
  测试:
    过滤: test_latin_result_budget_unchanged
    层级: 单元
  当 5000 字符纯拉丁输入经 ResultBudget 处理
  那么 截断行为与原 chars/4（3600 字符=900 token）语义一致
  （CJK 加权对非 CJK 输入不可见）

场景: 截断不切断多字节字符
  测试:
    过滤: test_truncation_stays_on_char_boundary
    层级: 单元
  假设 含 CJK/emoji/组合字符的文本
  当 take 截断到剩余预算
  那么 结果始终为合法 UTF-8（字符边界处切断，不产生孤立 continuation byte）
