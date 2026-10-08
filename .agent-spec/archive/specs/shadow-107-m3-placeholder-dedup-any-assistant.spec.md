spec: task
name: "shadow-107-m3-placeholder-dedup-any-assistant"
inherits: project
tags: [m3, review-fix, core, class-level, role-alternation, done]
depends: [shadow-099-m3-role-alternation-after-failure]
estimate: 0.5d
---

## 意图

处置 M3 七轮评审 finding：**失败占位符去重只匹配完全相同文本**——`inject_assistant_failure_placeholder`（agent/mod.rs:706-720）的 dedup 仅当最后一条消息是内容完全相同的占位符才跳过；若失败轮尾部是**任意其他 assistant 消息**，注入会叠出 `[assistant, assistant]` 相邻角色——Anthropic roles must alternate 硬 400，正是 099 合约要防的失败形态。

事实链：dedup 条件 `message.role == "assistant" && message.content == Some(placeholder)`（711-713）——内容不同的占位符或任何非占位符 assistant 消息（纯文本答复、assistant_tool_calls 公告）都不命中；正常 CLI/SDK 流程每次 run_turn 前必注入 user 消息（尾部恒为 user），但 `run_turn` 是公开 API 且 099 的防御目标是「任何失败形状下相邻角色合法」——注入点（778、842）必须在尾部为**任意** assistant 消息时跳过。

**交互推演**：占位符的职责是「保证下一轮 user 注入不与上一 user 相邻」——当尾部已是 assistant 时该职责已满足，再注入就是制造 `[assistant, assistant]`；dedup 判据应基于**角色**而非**内容**。修复触碰的既有机制：`ChatMessage` 角色、`mark_sent` 冻结语义（占位符仍须 mark_sent 加入 wire 前缀，不变）。

## 已定决策

- **dedup 判据改为「尾部任意 assistant 消息即跳过」**：`inject_assistant_failure_placeholder` 在推送前检查 `messages.get().last()` 是否 `role == "assistant"`（无论内容），是则直接返回——相邻角色合法时绝不追加。
- **占位符内容与 mark_sent 语义不变**：占位符仍为纯文本 assistant 消息、仍 `mark_sent`（005 不可变、099 交替语义、102 的 `last_assistant_at` 不更新决策均不变）。
- **反向实现捕获力**：新测试构造尾部为 assistant 文本/assistant_tool_calls 的失败轮，断言不追加占位符；撤掉修复（回退内容匹配 dedup）测试必须红。
- **零回归纪律**：099 既有场景原样通过——`test_failed_turn_injects_assistant_error_message`、`test_empty_response_injects_assistant`、`test_cancel_and_timeout_do_not_inject_assistant`、`test_injected_assistant_marked_sent`、`test_failure_injection_deduplicated`（同文占位符去重保留——广义判据覆盖之；原列 `test_exhausted_iterations_injects_assistant` 已随迭代硬帽删除，见 shadow-143）。

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（inject_assistant_failure_placeholder + 测试）

### 禁止做
- 不允许尾部为任意 assistant 消息时仍追加占位符（[assistant, assistant] 即半完成形态）
- 不允许改动占位符文本格式或 mark_sent 语义（099/005 纪律不动）
- 不允许移除占位符的注入职责（user 尾部失败轮仍必须注入）

## 完成条件

场景: 尾部为 assistant 文本时失败不追加占位符（critical）
  测试:
    过滤: test_failure_after_assistant_text_no_placeholder
    层级: 单元
  假设 会话尾部最后一条消息为 assistant 纯文本（上一轮成功答复）
  当 无新 user 注入直接 run_turn 且 provider 失败
  那么 store 消息数不增加
  并且 尾部仍为该 assistant 文本消息

场景: 尾部为 assistant_tool_calls 时失败不追加占位符
  测试:
    过滤: test_failure_after_assistant_tool_calls_no_placeholder
    层级: 单元
  假设 会话尾部最后一条消息为 assistant_tool_calls（无 tool_result 的孤立公告）
  当 直接 run_turn 且 provider 失败
  那么 不追加占位符
  并且 store 最后一条消息仍为 assistant 角色

场景: 尾部为 user 时失败仍注入占位符（099 主职责）
  测试:
    过滤: test_failed_turn_injects_assistant_error_message
    层级: 单元
  当 尾部为 user 的轮失败
  那么 追加 "[assistant error: ...]" 占位符并 mark_sent
  并且 会话任意相邻对无同角色（user,user 或 assistant,assistant）

场景: 同文占位符去重保留
  测试:
    过滤: test_failure_injection_deduplicated
    层级: 单元
  当 尾部已是相同占位符
  那么 不追加第二个占位符

场景: 占位符冻结语义不变
  测试:
    过滤: test_injected_assistant_marked_sent
    层级: 单元
  当 占位符注入后尝试改写该消息
  那么 改写被拒绝（不可变性错误）

场景: 零回归——099 既有场景原样通过
  测试:
    过滤: test_failed_turn_injects_assistant_error_message
    层级: 单元
  假设 尾部为 user 的轮失败
  当 运行既有 099 场景套件（`test_failed_turn_injects_assistant_error_message`、`test_empty_response_injects_assistant`、`test_cancel_and_timeout_do_not_inject_assistant`、`test_injected_assistant_marked_sent`、`test_failure_injection_deduplicated`）
  那么 全部通过（含空响应、取消不注入、冻结、同文去重）

<!-- lint-ack: precedence-fallback-coverage — 「尾部任意 assistant 即跳过」的判据由前两场景（assistant 文本/assistant_tool_calls 尾部）直接断言，无额外次序链 -->
<!-- lint-ack: implicit-dep — "[assistant error: ...]" 占位符文本由 099 合约定义，本合约继承其格式，重复定义即漂移 -->
<!-- lint-ack: external-io-error-strength — 零回归场景套件经 ScriptedProvider 失败注入验证，provider 即被测行为面，无真实外部 I/O -->
<!-- lint-ack: verification-metadata-suggestion — 零回归场景由脚本化 provider 计算验证，无需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按 dedup 判据维度平铺 -->
