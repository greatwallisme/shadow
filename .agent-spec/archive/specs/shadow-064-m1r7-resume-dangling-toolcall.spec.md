spec: task
name: "shadow-064-m1r7-resume-dangling-toolcall"
inherits: project
tags: [m1, review-fix, correctness, resume, done]
depends: [shadow-003-session-persistence, shadow-036-m1r3-credential-resume, shadow-044-m1r4-core-loop]
estimate: 1d
---
## 意图

处置 M1 第七轮评审发现的 resume 悬挂 ToolCall 永久报废缺陷（CONFIRMED，多文件交叉验证实证）。机制链：
(1) 一个 turn 在 `execute_tool_calls` 中途被全 turn 超时（`DEFAULT_TURN_TIMEOUT`=2min，发生在多调用批量中某
调用执行期）打断——`execute_tool_calls` 先把**全部** ToolCall 事件推进 events 再 await 结果，超时丢 future 于
中途 → events 含 ToolCall 事件但无对应 ToolResult；(2) run.rs:578 错误路径 `persist_terminal_events` 把
`agent.last_events()`（含悬挂 ToolCall）写入 JSONL；(3) 之后 resume：`reconstruct_messages`（run.rs:232）把
悬挂 ToolCall 事件重建成带 `tool_calls` 的 `assistant_tool_calls` 消息，`restore_messages`→`mark_sent()` 将其
**冻结**（`sent_count = len`）；(4) `prune_orphaned_tool_calls`（context/mod.rs:182）只清理 `index >= sent_count`
的 unsent 孤儿，冻结的悬挂消息永不被清 → 续轮请求携带无 tool 结果匹配的 `tool_calls` → provider 400
（OpenAI 兼容契约要求 tool 消息紧随其后）→ 每次续轮、每次 resume 均复现，会话**永久报废**。进程内恢复
（同进程下一轮 prune unsent）是有效的，但持久化后的悬挂事件在跨进程 resume 时无任何净化路径。本合约在
消息重建层净化悬挂调用——正常（全解析）resume 的 wire 前缀逐字节不变，悬挂段不进入续轮请求。

[2026-10-05 批2修订]（第三方复审 core-agent N1/N2/N3，同族三面一并入本约）：
(1) post_tool_use feedback 事件（`HookContextInjected`）不得落在批内多个 `ToolResult` 事件**中间**
——恢复重建经 `injected_reminder_text` 把它还原成 user 消息会拆散 064 配对（`well_formed_tool_pairs`
只认连续 tool 段）。发射点改为批尾统一浮出（live 语义不变：feedback 仍附加进对应 tool_result 正文，
事件面只作恢复面输入，批尾浮出与 live 前缀字节一致）。(2) pre_tool_use rewrite 的重发
`ToolCall` 事件在恢复面按已解决 call_id 覆盖参数（live 语义=rewrite 版生效），重建不得产出
重复 call_id（provider 400 + 前缀分叉面）。(3) 被拒 call 的 tool_result 消息 push 与事件发射
同用 `original_order` 排序——live 消息序与恢复消息序一个形状，HashMap 迭代序不得进入任何持久化面。

## 已定决策

- 修复点在 `reconstruct_messages`（shadow-cli/src/run.rs）：收集会话中所有被 `ToolResult` 事件解析的 call_id 集合；
  `flush_assistant` 只把「已解析」的 tool_calls 保留在 assistant 消息上，未解析的调用在该分段末尾**丢弃**
- 有正文的悬挂段保留正文（纯 assistant text，`tool_calls` 清空），与进程内 prune「有正文孤儿保正文清调用」语义一致；
  无正文悬挂段整体丢弃
  （[064 修订 2026-09-26 CTX-1 随车] 「一致」的精确化：进程内 prune 经 005 修订后对部分回填
  形态保留已回填子集，resume「保留已解析调用」与 prune「保留已回填调用」对全部事件形状一致
  ——原措辞只对零结果形态成立。本合约「不改 prune 的 unsent-only 语义」决策不变：修正仍在
  unsent 域内，冻结前缀不可触碰）
- 在**每次** `flush_assistant`（而非仅流末）应用解析过滤：`[ToolCall(A), ToolCall(B), ToolResult(A)]` 重建为
  assistant_tool_calls[A] + tool(A)，B 不入任何消息——B 在流末丢弃
- 正常 resume（每个 ToolCall 均被 ToolResult 关闭）重建结果与现状逐字节一致（回归不变量）
- 不改 `prune_orphaned_tool_calls` 的 unsent-only 语义；不改 `mark_sent` 冻结语义；**不删除/改写 JSONL 中已持久化的
  悬挂 ToolCall 事件**（审计记录保留其「该轮尝试调用过工具」的语义，仅消息重建时净化）

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs（`reconstruct_messages` 及 `flush_assistant` 辅助函数与其测试；
  2026-10-05 批2修订：`push_tool_call`/`well_formed_tool_pairs`/`resolved_call_ids` 恢复面
  一并入约——rewrite 覆盖与配对不变量都在此面）

### 禁止做
- 不改变 `prune_orphaned_tool_calls` 只清 unsent 的语义（冻结前缀不可变，055 前缀稳定第一法则）
- [2026-10-05 批2修订] 不把批内 hook feedback 事件夹在任何 ToolResult 事件中间发射
  （批尾浮出单点，恢复面与 live 面一个序）
- [2026-10-05 批2修订] 恢复面不得产出重复 call_id 的 assistant_tool_calls（rewrite
  以覆盖参数语义收口；事件序去重只在重建层，JSONL 已持久化行不改写）
- 不删除/改写 JSONL 中已持久化的悬挂 ToolCall 事件（审计完整性；净化只在消息重建层）
- 不改变正常（全解析）resume 的 wire 前缀字节（缓存命中不回归）
- 不在 provider / agent loop / rollout 层加特判或新过滤逻辑
- 不引入对事件顺序的额外假设（净化仅基于 ToolResult 是否存在）

## 完成条件

### Rule: reconstruction-wellformedness-invariant — 重建输出满足 tool 配对不变量（类级）

本规则把「resume 重建的消息序列对任意事件尾都满足 tool 配对不变量」作为**一个类**约束：任何携带非空
`tool_calls` 的 assistant 消息，其后紧邻的 `tool` 消息段必须覆盖其全部 call_id。该不变量在重建路径内建断言，
任何未来事件形状违反即被捕获，而非等待下一轮评审发现新实例。

场景: 全部失败形状的重建输出满足配对不变量（critical，表驱动）
  标签: critical
  测试:
    过滤: test_reconstruct_output_always_wellformed
    层级: 单元
  当 对失败形状表逐条 reconstruct_messages：
    [TurnStarted, ToolCall(c1), Error(interrupted)]（悬挂于流末）
    [ToolCall(a), ToolCall(b), ToolResult(a), Error(interrupted)]（批量中途悬挂）
    [ToolCall(c1), TextDelta("doing"), Error(interrupted)]（有正文悬挂）
    [ToolCall(a), ToolResult(a), ToolCall(b), ToolResult(b)]（全解析）
    []（空事件集）
  那么 每条输出满足不变量：任何 `tool_calls` 非空的 assistant 消息，其后紧邻 `tool` 消息段覆盖其全部 call_id

场景: 重建路径内建 well-formedness 断言（结构守卫）
  测试:
    过滤: test_reconstruct_wellformedness_guard_active
    层级: 单元
  当 检查 reconstruct_messages 的生产代码路径
  那么 存在一个断言/显式校验（debug_assert 或等价）在产生消息时验证配对不变量——任何未来事件形状违反即被捕获，
  而非仅依赖测试用例覆盖

### Rule: dangling-tool-call-reconstruction-clean — 悬挂 ToolCall 重建净化

场景: 纯悬挂 ToolCall（无正文）不进入重建消息（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_drops_dangling_tool_call
    层级: 单元
  当 reconstruct_messages([TurnStarted, ToolCall(call_id="c1", tool_name="bash"), Error(kind="interrupted")])
  那么 返回消息中不存在任何 `tool_calls` 非空的 assistant 消息（悬挂调用被丢弃）

场景: 有正文的悬挂段保留正文、清空调用（critical）
  标签: critical
  测试:
    过滤: test_reconstruct_keeps_text_of_interrupted_segment
    层级: 单元
  当 reconstruct_messages([ToolCall(call_id="c1"), TextDelta("doing work"), Error(kind="interrupted")])
  那么 恰有一条 assistant 消息，其正文含 "doing work" 且 `tool_calls` 为空

场景: 部分解析批量只保留已解析调用
  测试:
    过滤: test_reconstruct_partial_batch_keeps_resolved_only
    层级: 单元
  当 reconstruct_messages([ToolCall(call_id="a"), ToolCall(call_id="b"), ToolResult(call_id="a"), Error(kind="interrupted")])
  那么 存在 assistant_tool_calls[a] + tool(a)；不存在任何携带 b 的 assistant 消息

### Rule: normal-resume-unchanged — 正常 resume 逐字节回归

场景: 全解析会话重建结果与现状一致（回归）
  测试:
    过滤: test_reconstruct_normal_resume_unchanged
    层级: 单元
  当 reconstruct_messages([ToolCall(call_id="a"), ToolResult(call_id="a"), UserPrompt("继续"), TextDelta("好")])
  那么 重建为 assistant_tool_calls[a] + tool(a) + user("继续") + assistant("好")，顺序与字段与修复前一致

### Rule: interrupted-session-resumes-and-continues — 悬挂会话可续轮

场景: 中断会话经 resume 后首个续轮请求无悬挂 tool_calls（集成）
  标签: critical
  测试:
    过滤: test_interrupted_session_resume_continuation_wellformed
    层级: 集成
  假设 一个 JSONL 会话含 [UserPrompt, TurnStarted, ToolCall(c1, "bash"), Error(interrupted)]（persist_terminal_events 产物）
  当 seed_from_store 重建消息并注入新提示后运行一个续轮（mock provider 捕获请求）
  那么 捕获的续轮请求消息中不存在 `tool_calls` 无匹配 tool 消息的 assistant 消息（无 provider 400 输入）

场景: 悬挂事件写入磁盘会话文件后 resume 净化（file-output 覆盖）
  测试:
    过滤: test_dangling_toolcall_persisted_to_file_then_resume_cleans
    层级: 集成
  假设 一个真实会话文件（.shadow/sessions 下），并向该文件写入 [TurnStarted, ToolCall(c1, "bash"), Error(interrupted)]
  当 从磁盘读取该文件并经 seed_from_store 重建消息
  那么 重建结果与「内存事件经 reconstruct_messages」一致（悬挂 c1 不进入任何 assistant 消息），
  且磁盘文件内容不被改写（净化只在消息层）

## 排除范围

- 悬挂 ToolCall 在进程内下一轮的 prune（`prune_orphaned_tool_calls`，已覆盖，本合约不改）
- 全 turn 超时机制与时长（合约 038/044 覆盖）
- provider 侧对 tool_calls/tool 消息配对的校验（上游契约，本合约保证我方不产出非法输入）
- 审计投影对悬挂 ToolCall 事件的展示（合约 031 覆盖，事件保留）
