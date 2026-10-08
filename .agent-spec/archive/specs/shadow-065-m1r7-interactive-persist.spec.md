spec: task
name: "shadow-065-m1r7-interactive-persist"
inherits: project
tags: [m1, review-fix, correctness, persistence, done]
depends: [shadow-009-cli-modes, shadow-031-auth-audit, shadow-048-m1r4-cli-modes]
estimate: 1d
---
## 意图

处置 M1 第七轮评审发现的交互模式会话持久化缺口（CONFIRMED）。run.rs 在每个 turn 前显式
`store.append(sid, &agent.user_prompt_event(&prompt))`（run.rs:565-570，注释明确「使审计投影包含用户输入」），
且失败 turn 用 `persist_terminal_events` 持久化终态事件（run.rs:578）；而 interactive.rs 两条都不做——
`run_turn` 本身**不产生** `UserPrompt` 事件（事件流只有 TurnStarted/TextDelta/ToolCall/ToolResult/Error），
用户提示仅存在于内存 message store。后果：(a) 交互会话 JSONL 只有回复与工具事件、零 UserPrompt →
审计投影（合约 031「包含用户输入」）缺失全部用户输入；(b) resume 时 `reconstruct_messages` 重建出
assistant 开头的会话（无 user 消息）→ 续轮请求首条消息是 assistant → DeepSeek/OpenAI 兼容 API 拒绝
（对话必须以 user/system 开头）→ 交互 resume 首个续轮即 400，功能实质报废。本合约让交互路径与 run 路径
对齐：每 turn 前持久化用户提示、失败 turn 持久化终态事件，使交互会话 JSONL 完整、审计含用户输入、resume
重建 user-first 会话。

## 已定决策

- 交互 `event_loop` 在每次 `run_turn` 前，若存在会话存储，先 `store.append(sid, &agent.user_prompt_event(&text))`（text 为实际注入的 trim 后提示，与 run.rs 同一入口、同一 `next_turn_id` 分组）——交互会话 JSONL 自此每 turn 含一条 `UserPrompt`，审计投影含用户输入，resume 重建 user-first 会话
- 交互失败 turn 用 `agent.last_events()` 持久化终态事件（与 run.rs `persist_terminal_events` 同语义），使 prompt 已有匹配 terminal event，resume 不重放悬空未答提示（合约 048）
- 持久化用户提示与持久化终态事件收敛为可单测入口（交互 `event_loop` 是终端绑定、不可直接驱动），event_loop 调用之，测试经该入口驱动；该入口与 run.rs 的 `user_prompt_event` / `persist_terminal_events` 共享同一事件构造语义
- 成功 turn 的事件仍一次性写入会话（现状不变，不逐事件重扫）

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（event_loop 与新增持久化辅助函数及其测试）

### 禁止做
- 不在 run.rs 重复添加（run.rs 已有该路径，保持单一实现）
- 不伪造 `UserPrompt` 以外的提示事件；不把 steer/pending 事件冒充用户提示
- 不改变 `run_turn` 的事件语义（UserPrompt 仍由 CLI 层持久化，不进 run_turn 事件流）
- 不向 model 层 / TUI 渲染注入持久化逻辑（渲染只消费事件）
- 不改变失败 turn 的内存内可见性（错误事件仍渲染到界面，持久化是增量而非替代）

## 完成条件

### Rule: prompt-persistence-symmetry — 有会话存储的 CLI 模式对提示持久化对称（类级）

本规则把「任何持有 SessionStore 的 CLI 注入模式，必须在 turn 前持久化用户提示、失败时持久化终态事件」作为
**一个类**约束。全量注入点枚举：run（持久化，基线）、interactive（本合约修复）、rpc（无会话存储，显式豁免）。
新增/扩展注入模式必须满足对称性，否则守卫失败。

场景: 持有会话存储的注入模式均产生 UserPrompt 事件（critical，表驱动）
  标签: critical
  测试:
    过滤: test_prompt_persistence_symmetric_across_modes
    层级: 集成
  当 逐一驱动 run 与 interactive 的持久化路径（各产生一轮）
  那么 两个模式都会话中均含 `UserPrompt` 事件（run 基线 + interactive 修复后对称）；
  rpc 模式无会话存储、显式豁免并在守卫注释说明（不伪造会话）

场景: 结构性守卫：每个生产注入点有对称持久化（结构守卫）
  测试:
    过滤: test_inject_sites_have_symmetric_persist
    层级: 单元
  当 扫描 CLI 生产源码（run.rs / interactive.rs / rpc.rs 的非测试段）的 `agent.inject` 调用点
  那么 每个生产注入点要么同路径持有 `user_prompt_event` 持久化，要么所在模式显式声明无会话存储
  （对称性守卫；新增注入模式未配持久化即失败）

### Rule: interactive-prompt-persisted — 交互用户提示持久化

场景: 交互 turn 后会话 JSONL 含用户提示（critical）
  标签: critical
  测试:
    过滤: test_interactive_turn_persists_user_prompt
    层级: 集成
  假设 交互持久化入口 + 一个新建会话 + ScriptedProvider
  当 注入提示 "帮我重构" 并持久化提示后记录该 turn
  那么 会话 resume 的事件中含一条 `UserPrompt`，其 text 为 "帮我重构"，且 turn_id 与该 turn 一致

场景: 交互会话 resume 重建 user-first 会话
  测试:
    过滤: test_interactive_resume_reconstructs_user_first
    层级: 集成
  假设 经交互路径产生连续两轮 [UserPrompt, TextDelta…] 的会话
  当 resume 并 reconstruct_messages
  那么 重建消息首条 role 为 "user"（不以 assistant 开头，续轮请求不被 provider 拒绝）

### Rule: interactive-failed-turn-persisted — 交互失败 turn 终态持久化

场景: 失败 turn 的终态事件持久化到会话（critical）
  标签: critical
  测试:
    过滤: test_interactive_failed_turn_persists_terminal_events
    层级: 集成
  假设 交互持久化入口 + failing provider + 新建会话
  当 注入提示后运行失败 turn 并持久化 last_events 终态事件
  那么 会话 resume 的事件含该失败的 `Error` 事件（prompt 有匹配 terminal event，resume 不重放悬空提示）

场景: 持久化入口与 run.rs 事件构造语义一致
  测试:
    过滤: test_interactive_persist_helper_shared_with_run
    层级: 单元
  假设 交互持久化入口与 run.rs 的持久化路径各有一个待比较的 turn
  当 分别构造用户提示事件并持久化
  那么 两者产生的 `UserPrompt` 事件 kind/text 语义一致（同一事件构造，非两套实现）

### Rule: single-user-prompt-per-turn — 每 turn 恰一条提示不重复

场景: 成功 turn 与提示各写一次、不重复
  测试:
    过滤: test_interactive_prompt_written_exactly_once
    层级: 集成
  假设 交互持久化入口 + 新建会话 + 两轮 ScriptedProvider
  当 连跑两轮（每轮先持久化提示再记录 turn）
  那么 会话 resume 的事件中 `UserPrompt` 恰两条，且与两轮提示一一对应

## 排除范围

- run 与 rpc 模式的提示持久化（run.rs 已有，rpc 由请求流驱动，不在本合约）
- 审计投影格式与导出（合约 031 覆盖；本合约只保证 UserPrompt 事件落库）
- 斜杠命令 / /clear / /compact 对会话的影响（合约 014/050/062 覆盖）
- 交互模式 resume 的双重读取效率问题（合约 070 覆盖）
