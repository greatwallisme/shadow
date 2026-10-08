spec: task
name: "shadow-105-m3-subagent-result-budget-fallback-discriminator"
inherits: project
tags: [m3, review-fix, core, subagent, class-level, budget, done]
depends: [shadow-097-m3-subagent-result-budget]
estimate: 1d
---

## 意图

处置 M3 七轮评审 finding：**097 回落分支对「文本被预算抹掉」误判为「纯 tool 轮无文本」，用全新预算重新计费全量最终文本**——组合父会话载荷可达 ~1800 token 超 1000 cap。

事实链：`ResultBudget::take` 在 `remaining_tokens == 0` 时 `text.clear()` 抹掉文本 delta（subagent/mod.rs:335-341）；`run_child` 的 `capped_final_text` 只累积**已计费截断后**的 TextDelta（262-308），工具载荷耗尽预算后最终文本被抹空 → `capped_final_text.is_empty()` 触发「纯 tool 轮」回落（293-306），对 `child.messages()` 全量最终文本用**新预算**（`ResultBudget::new()`）重计一次 → 父会话可见 = 事件流 ~900 token 工具载荷 + 注入 ~900 token 全量文本 ≈ 1800 token。契约 097 只授权回落给「无 text delta 的轮」；代码无法区分「无文本」与「文本被预算抹掉」。

**交互推演**：回落分支的触发判据必须来自**未截断前的事件形状**（本轮是否产出过任何 TextDelta），而非截断后的累积结果；同一轮内父会话事件面与注入面必须一致（F15 连带：预算在文本中途耗尽时事件面为截断文本、注入面为全量文本的语义漂移同罚）。修复触碰的既有机制：`cap_events` 的截断语义、`RESULT_TOKEN_CAP`/`WRAPPER_RESERVE_TOKENS` 常量、`fit_tokens` 加权计费——均不得改。

## 已定决策

- **回落判据改为「本轮从未产出 TextDelta」**：`run_child` 在 `cap_events` 之前记录每轮事件流中是否存在 TextDelta（未截断形状）；仅当**全程无 TextDelta** 才走 `child.messages()` 回落（契约 097 授权的纯 tool 轮）；文本存在但被预算截断/抹掉时**不回落到新预算**。
- **被抹文本的注入面与事件面一致**：文本被预算耗尽时，注入最终文本 = 事件流可见的截断文本（同一字节同一展示，双面一致）；不回读 `child.messages()` 全量。
- **组合 cap 守卫（反向实现捕获力）**：新测试用真实 child（工具轮 + 长文本答复）断言事件流 TextDelta/工具载荷与注入文本的组合 token 数 ≤ `RESULT_TOKEN_CAP`；把修复撤掉（回退到新预算回落）测试必须红。
- **零回归纪律**：097 既有场景原样通过——`test_final_text_derived_from_capped_events_not_double_charged`、`test_tool_only_turn_final_survives_independent_budget`（纯 tool 轮回落保留）、`test_result_budget_charges_bytes_once`、`test_cjk_result_budget_weighted`、`test_latin_result_budget_unchanged`。

## 边界

### 允许修改
- crates/shadow-core/src/subagent/mod.rs（run_child 回落判据 + 相关测试）

### 禁止做
- 不允许「文本被预算抹掉」的轮走新预算回落（组合超 cap 即半完成形态）
- 不允许同一轮事件面与注入面展示不同文本（语义漂移同罚）
- 不允许改动 `take`/`cap_events`/`fit_tokens` 的计费语义（097 加权单源不动）
- 不允许测试只用合成事件列表（必须有真实 child 工具轮 + 文本答复的组合场景）

## 完成条件

场景: 工具载荷耗尽预算后最终文本与事件面一致（critical）
  测试:
    过滤: test_tool_heavy_turn_final_matches_capped_events
    层级: 单元
  假设 子代理先产出大参数工具调用（≥900 token 载荷）
  当 随后输出长文本答复并完成
  那么 注入的最终文本等于事件流中可见的截断 TextDelta 文本
  并且 事件流 TextDelta 与注入文本的组合 token 数 ≤ RESULT_TOKEN_CAP

场景: 纯 tool 轮回落保留（097 授权形态）
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  当 子代理全程无 TextDelta（纯工具轮）
  那么 最终文本经独立预算取自 child.messages() 最后 assistant 消息
  并且 结果非空

场景: 文本部分计费不被回落覆盖
  测试:
    过滤: test_partially_charged_final_not_refunded
    层级: 单元
  假设 事件预算剩余 100 token
  当 子代理输出 400 token 最终文本
  那么 注入文本为截断后 400 字符（100 token）
  并且 不触发回落分支（child.messages() 全量不回读）

场景: 组合 cap 反向实现捕获
  测试:
    过滤: test_combined_parent_visible_within_cap
    层级: 单元
  当 子代理工具轮 + 长文本答复的完整流程运行
  那么 事件流全部文本载荷与注入文本的总 token 数 ≤ RESULT_TOKEN_CAP

场景: child 失败轮不产生回落注入（异常路径）
  测试:
    过滤: test_child_failure_no_fallback_injection
    层级: 单元
  假设 子代理首轮即失败（provider 错误）
  当 run_child 运行
  那么 返回 SubagentError
  并且 无最终文本注入（回落分支不触发）
  并且 事件流含 subagent 错误事件

<!-- lint-ack: precedence-fallback-coverage — 「无 TextDelta 才回落」的判据优先级由「纯 tool 轮回落保留」与「文本部分计费不被回落覆盖」两场景正反断言，判据本身即场景主题 -->
<!-- lint-ack: bdd-rule-grouping — 场景按预算行为维度平铺，无跨规则共享前提 -->
<!-- lint-ack: external-io-error-strength — child 失败路径经 ScriptedProvider 错误注入验证，provider 即被测行为面，无真实外部 I/O -->
<!-- lint-ack: verification-metadata-suggestion — child 失败路径由脚本化 provider 计算验证，无需人工审核 -->
