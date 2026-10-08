spec: task
name: "shadow-113-m3-subagent-tool-only-result-reachability"
inherits: project
tags: [m3, review-fix, core, subagent, class-level, budget, done]
depends: [shadow-105-m3-subagent-result-budget-fallback-discriminator, shadow-097-m3-subagent-result-budget]
estimate: 1d
---

## 意图

处置 M3 八轮评审 finding：**105 的工具轮回落分支结构性死路径**——纯工具轮子代理的 assistant 消息 content 恒 `None`（content 只由 TextDelta 累积，而任何 TextDelta 都置 `saw_text_delta=true` 跳过回落），回落分支 `unwrap_or_default()` 恒返回空串——"工具轮结果仍到达父会话"的 097 承诺从未兑现；父模型 context 只收到 `[subagent result] ` 空文本，工具工作成果（ToolResult 事件）只在会话 JSONL 事件流，不进父模型上下文。

事实链：`run_child` 的回落分支（subagent/mod.rs:307-323）读 `child.messages()` 最后 assistant 的 content——纯工具轮的 assistant 消息是 `assistant_tool_calls(content=None)`（agent/mod.rs:808-811 用 `phase.assistant_text`——其值只由 TextDelta 累积（agent/mod.rs:857-881））——`saw_text_delta=false` 时 content 恒 None → 空串；`test_tool_only_turn_final_survives_independent_budget` 手工喂人工字符串断言其穿过预算——运行时不可达分支。

**判据可达性（R8 反思强制前置②）**：判据 `!saw_text_delta` 成立时，回落分支读取的数据流（child.messages 最后 assistant 的 content）必须推演——恒 None → 分支空转。修复必须让**工具轮的工作成果**（工具结果文本）进入父模型上下文，而非只修判据。

## 已定决策

- **工具轮结果注入**：`run_child` 在 `!saw_text_delta` 时，回落内容改为从 child 事件流的 `ToolResult` 载荷（`ToolResultRef::Inline` 文本 / Spilled 的路径引用）聚合——聚合数据源是 **`cap_events` 之后**的事件（已计费，与 105「事件面=注入面」一致），聚合文本经独立预算计费后作为最终文本注入（工具结果即子代理的产出）；`child.messages()` 的 assistant content 不再作为回落数据源。
- **判据与数据源一致**：回落分支的数据源（ToolResult 聚合）与判据（`!saw_text_delta`）同侧——工具轮的事件流必有 ToolResult，判据成立时数据源非空；不再读取判据成立时恒空的消息字段。
- **测试形状纪律（R8 反思①）**：新测试用真实工具轮子代理（provider 只发 tool_call + 工具执行产生 ToolResult）断言注入文本非空且含工具结果内容——删除/改造喂人工字符串的不可达断言（`test_tool_only_turn_final_survives_independent_budget` **保留测试名**——097 合约的 lifecycle selector 引用它——只改断言体：独立预算语义保留、数据源改为 ToolResult 聚合）。
- **零回归纪律**：097/105 既有场景原样通过——`test_tool_heavy_turn_final_matches_capped_events`、`test_partially_charged_final_not_refunded`、`test_combined_parent_visible_within_cap`（组合 cap 不变量不变）、`test_child_failure_no_fallback_injection`。

## 边界

### 允许修改
- crates/shadow-core/src/subagent/mod.rs（run_child 回落数据源 + 测试）

### 禁止做
- 不允许回落分支读取判据成立时恒空的数据（assistant content 即半完成形态）
- 不允许工具轮子代理注入空结果（工具结果必须到达父模型上下文）
- 不允许组合父会话载荷超 `RESULT_TOKEN_CAP`（组合 cap 不变量不动）
- 不允许测试钉运行时不可达的分支（测试数据必须经真实运行时路径）

## 完成条件

场景: 工具轮子代理结果到达父会话（critical）
  测试:
    过滤: test_tool_only_turn_injects_tool_result_summary
    层级: 单元
  假设 子代理 provider 只发 tool_call（工具执行返回结果文本 "the tool answer"）
  当 运行子代理
  那么 注入的最终文本非空
  并且 最终文本包含 "the tool answer"（工具结果聚合）

场景: 聚合结果受独立预算约束
  测试:
    过滤: test_tool_only_turn_result_budget_applies
    层级: 单元
  假设 工具结果超长（超 900 token）
  当 运行子代理
  那么 注入文本被截断到独立预算内
  并且 组合载荷 ≤ RESULT_TOKEN_CAP

场景: 文本轮行为不变（零回归）
  测试:
    过滤: test_tool_heavy_turn_final_matches_capped_events
    层级: 单元
  当 子代理产出文本（含被预算截断，既有场景 `test_tool_heavy_turn_final_matches_capped_events`、`test_partially_charged_final_not_refunded`、`test_combined_parent_visible_within_cap` 原样通过）
  那么 注入文本等于事件面可见文本
  并且 回落分支仅在 `!saw_text_delta` 时触发且数据源为 ToolResult 聚合（判据与数据源同侧）

<!-- lint-ack: external-io-error-strength — child 失败路径经 ScriptedProvider 错误注入验证，provider 即被测行为面，无真实外部 I/O -->
<!-- lint-ack: verification-metadata-suggestion — 工具轮结果聚合由脚本化 provider 计算验证，无需人工审核 -->
<!-- lint-ack: precedence-fallback-coverage — 「无 TextDelta 才回落」的判据优先级由工具轮与文本轮两场景正反断言，判据本身即场景主题 -->
<!-- lint-ack: bdd-rule-grouping — 场景按结果可达性维度平铺 -->

场景: child 失败无注入（异常路径）
  测试:
    过滤: test_child_failure_no_fallback_injection
    层级: 单元
  当 子代理首轮失败
  那么 返回错误事件且无最终文本注入
