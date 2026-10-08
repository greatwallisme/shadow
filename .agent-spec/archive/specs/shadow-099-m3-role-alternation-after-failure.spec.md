spec: task
name: "shadow-099-m3-role-alternation-after-failure"
inherits: project
tags: [m3, review-fix, core, anthropic, class-level, reference, done]
depends: [shadow-098-m3-compaction-summary-cap-enforcement]
estimate: 1d
---

## 意图

处置 M3 六轮评审确认的自动化健壮性缺陷：**失败轮次后连续 user 消息相邻，缺
少 assistant 消息回填**。参考实现（claude code 泄漏源码）通过在内层退出路径注入
assistant API-error 消息保持 user/assistant 交替，本合约在 shadow 补齐同族机制。

失败路径事实链（shadow core）：
- `AgentLoop::run_turn`（agent/mod.rs:521）→ `drive_turn`（591）。
- provider 失败时 `drive_turn`（634 行）只 `events.push(EventKind::Error)` 并
  `return Err(...)`，**不向 `messages` 追加任何 assistant 消息**。
- 下一轮 `run_turn` 里 `inject`（341 行）直接 `self.messages.push(ChatMessage::text("user", ...))`。
- 于是 `messages` 出现 `[user(A失败), user(B)]` 相邻（中间无 assistant）。

对照参考实现（/root/project/reference/claude-code）：
- `normalizeMessagesForAPI`（runtimeHelpers.ts:82）按类型过滤，**不合并相邻同角色**；
  `userMessageToMessageParam`/`assistantMessageToMessageParam`
  （claudeLegacyRuntime.ts:612/657）逐条产出 `MessageParam`。
- 关键：claude code **在退出/失败路径注入 assistant 错误消息**——
  `createAssistantAPIErrorMessage`（runtimeHelpers.ts:29）用于
  `query.ts:619/950/966`（如 prompt-too-long 阻塞时 `query.ts:619`），保证失败后
  下一条 user 之前存在 assistant，绝不出现 user→user 相邻。

shadow 缺该机制，失败后以 `[user, user]` 进入下一轮——与参考实现的健壮性模型
相悖；且 Anthropic Messages API 对连续同角色消息严格（历史上 `roles must
alternate` 400，参考实现据此维持交替），一旦上游拒绝即整轮失败。

## 已定决策

- **失败轮次注入 assistant 错误消息**：`drive_turn` 在 provider 失败的
  `return Err(error)` 之前，向 `self.messages` 追加一条 `role: "assistant"`
  的文本消息，内容为失败描述（如 `[assistant error: <error>]`），**消息内容与
  `EventKind::Error` 事件语义一致**。这样下一个 user 注入时上方已有 assistant，
  维持角色交替。
  - 该 assistant 消息为**占位语义**（标记本轮失败、便于诊断），进入下一轮请求的
    wire 前缀，与 claude code 的 `isApiErrorMessage` 同构。
  - **仅 text 消息**（无 tool_calls），保证序列化后是合法 assistant 文本块，
    可被所有适配器（OpenAI/DeepSeek 的 role=assistant、Anthropic 的 text 块）接受。
  - 注入后**标记 sent**（与普通 assistant 回复一致，进入下一轮请求；005 不变性：
    注入后不可再改）。
- **Guard：仅失败注入，不注入于正常收敛与 tool_calls 路径**：
  - provider 错误（`LoopError::Provider`）→ 注入。
  - `EmptyResponse`（provider 空流）→ 注入（同为失败）。
  <!-- shadow-148 修订：本列表原有的迭代耗尽注入条目随硬帽机制整体删除
       （见 shadow-143）；该错误不复存在，注入家族仅余上述失败态。 -->
  - `Cancelled` / `TimedOut`（run_turn 外层 whole-turn 超时 drop 了 drive_turn future，
    drive_turn 不执行到注入点）→ **不注入**（future 被 drop；超时路径由 run_turn
    自推 `interrupted` 事件，不经过此处；Cancelled 由外部取消，不应改会话消息）。
  （钉定场景：`test_failed_turn_injects_assistant_error_message`、
  `test_empty_response_injects_assistant`、`test_cancel_and_timeout_do_not_inject_assistant`）
- **消息去重/幂等**：注入前检查 `messages` 最后一条是否已是本轮已注入的
  assistant 错误消息，避免同一轮多次失败重复注入（`drive_turn` 单轮多次 provider
  尝试只会有一条最后错误，但防御性去重防重入）。
- **轮序正确性**：注入的 assistant 消息不占用独立 event 计数；`EventKind::Error`
  事件照旧推进（本合约只补 messages 层的 assistant 占位，不改事件流）。
- **参考实现对照**：行为与 claude code 的 `createAssistantAPIErrorMessage` 同构
  （失败后注入 assistant 错误消息）。
<!-- lint-ack: decision-coverage — 参考实现对照属设计出处记录，行为本身由 test_failed_turn_injects_assistant_error_message 场景钉定 -->

- 零回归纪律：038/044/052 既有失败场景原样通过——`test_provider_failure_surfaces_error_event`、
  `test_stream_idle_timeout_kind_is_timeout`、`test_phase_timeout_still_applies`
  （phase 超时 → provider idle 错误 → 注入）、`test_empty_response_is_error`
  （原列 `test_tool_iterations_exhausted` 已随迭代硬帽删除，见 shadow-143）。
<!-- lint-ack: decision-coverage — 零回归条引用的测试属 038/044/052 合约场景面，由各合约 lifecycle 守护 -->

## 边界

<!-- lint-ack: decision-coverage — 失败注入决策由 failure-injects-assistant 规则
场景覆盖；guard / 去重决策由 no-inject-on-cancel-timeout 与 dedup 场景覆盖；
参考实现对照由 reference-parity 场景覆盖；零回归由各场景覆盖；决策关键词为技术
中文表述未被 matcher 识别 -->

### 允许修改
- crates/shadow-core/src/agent/mod.rs（drive_turn 失败路径注入 assistant 错误消息 +
  去重 + sent 标记）
- crates/shadow-core/src/agent/mod.rs 测试（新守卫注入测试）
- crates/shadow-core/src/context/mod.rs（若 MessageStore 需要辅助方法判断末条
  role / 注入哨兵，仅当实现需要）

### 禁止做
- 不允许失败轮次后 `messages` 出现 `[user, user]` 相邻（若无 assistant 占位即半
  完成形态）
- 不允许在 `Cancelled`/`TimedOut` 路径注入 assistant 错误消息（drive_turn future
  被 drop 不执行到注入点；在这两路径构造注入会破坏 run_turn 外层超时语义）
- 不允许把注入的 assistant 消息做成工具结果或 tool_calls（必须是纯 text 块，
  保证跨适配器 wire 合法）
- 不允许改事件流 / EventKind::Error 的推进逻辑（本次只补 messages 层占位）
- 不允许用 `unwrap`/`expect` 处理注入（消息构造失败须静默降级，不崩溃整轮）
- 不改 `inject` / `restore_messages` 的基础语义
- 不新增依赖

## 完成条件

### Rule: failure-injects-assistant — 失败轮次注入 assistant 错误消息维持交替

场景: provider 失败后下轮 user 上方有 assistant（critical）
  标签: critical
  测试:
    过滤: test_failed_turn_injects_assistant_error_message
    层级: 集成
  假设 一个必失败的 provider（第 1 轮返回 provider 错误）
  当 第 1 轮 run_turn 失败，随后第 2 轮 inject(user) 并 run_turn
  那么 第 2 轮请求的 messages 中 user(B) 之前存在一条 role=assistant 文本消息
  并且 该 assistant 消息内容含失败描述
  （无 `[user, user]` 相邻）

场景: EmptyResponse 也注入（critical）
  标签: critical
  测试:
    过滤: test_empty_response_injects_assistant
    层级: 单元
  假设 一个返回空流（无文本无工具）的 provider
  当 该轮 run_turn
  那么 注入 assistant 错误消息（EmptyResponse 亦为失败态）

（修订 2026-08-23：原「ToolIterationsExhausted 注入」场景随迭代硬帽机制整体删除——耗尽错误不复存在，
注入路径由其余失败态覆盖；见修复合约 shadow-143。）

### Rule: no-inject-guard — 取消/超时路径不注入

场景: Cancelled / whole-turn 超时不注入
  测试:
    过滤: test_cancel_and_timeout_do_not_inject_assistant
    层级: 单元
  当 外部 cancel 或 whole-turn 超时终止 drive_turn
  那么 messages 不被追加 assistant 错误占位
  （drive_turn future 被 drop 不执行到注入点；注入路径仅覆盖 drive_turn 内可达的
  失败返回）
<!-- lint-ack: external-io-error-strength — Cancelled/whole-turn 超时是调度层取消语义（future drop）而非传输 I/O 失败，行为钉定在 drive_turn 注入点，假 provider 即真实 seam -->

### Rule: dedup-and-sent — 注入去重且标记 sent

场景: drive_turn 注入去重
  测试:
    过滤: test_failure_injection_deduplicated
    层级: 单元
  假设 drive_turn 在注入点被多次触发（防御重入）
  当 注入 assistant 错误消息
  那么 末条已是同轮注入的占位时不重复追加

场景: 注入消息标记 sent 进入下一轮请求
  测试:
    过滤: test_injected_assistant_marked_sent
    层级: 单元
  当 失败注入后检查 MessageStore 状态
  那么 注入的 assistant 消息已被标记 sent（005 不变性：进入下一轮 wire 前缀）
