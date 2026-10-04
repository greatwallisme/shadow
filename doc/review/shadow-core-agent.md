# 审核报告：shadow-core / agent 面（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前生产代码 + 旧 finding 逐条复核 + 跨 crate 装配/消费点核对；未跑 cargo） |
| 规模 | agent 面生产 ≈ 7800 行（mod 1640 / turn 3072 / compaction 1295 / hooks 1065 / events 556 / title 143）；subagent 生产 2411 行（仅高层核对） |
| 参照合约 | 002/005/006/020/026/027（主干）+ 036/038/143/149/163/**181**/187/200/213/224/**229**/**232**（本轮涉及）+ 197/216/217/225 |
| 需求追溯 | REQ-SHADOW-001/002/008/015/019（本轮未重跑 `agent-spec trace`） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `src/tools`、`src/tooling`、`src/context`、`src/compaction` 本体（仅在 agent 行为依赖处引用）；`subagent/` 只做高层核对（详见独立报告）；未逐行读 mod.rs 全部 1.8 万行测试段，仅核对其守卫语义与位置 |

## 0. 结论摘要

旧报告（2026-09-22）的 **12 条 finding（AG-1 ~ AG-12）本轮逐条复核，全部已修复或已归真，零残留**：AG-1 的 base 白名单已改为父上下文全量副本并补生产装配守卫；AG-2 的 relay origin 覆写已加 `origin.is_none()` 门、去重账本改为 `subagent_record_key` 插入即判并每回合清空；AG-3 抽出 `finish_store_replacement` 单点收尾 + `clamp_span_range` 越界降级；AG-4 加区间重叠跳过；AG-5 加 `remap_after_rebuild` / `shift_after_removals` 两向坐标维护；AG-6 死 API 退役且 026 措辞归真；AG-7 键改记录身份指纹；AG-8/AG-11 陈旧注释与死枚举删除；AG-9 `parent_envelope` 改用注入时钟；AG-10 四条注入通道全部过 `sanitize_trusted_content`；AG-12 标题输入改时序正序。

本轮 NEW 的问题集中在新近接线面（163/229 hooks 反馈与会话恢复的交互）与几处文档-实现漂移，**未发现 P1**。最值得优先处理的是两条「live 消息序 / 事件序 / 恢复重建序三者不一致」缺陷（N1/N2），它们在 debug 构建下会触发 `reconstruct_messages_stamped` 的 `debug_assert`，在 release 下会产生前缀不一致甚至不合法的 wire。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N1 | **P2** | `post_tool_use` feedback 作为 `HookContextInjected` 落在同一批多个 tool_result **中间**，恢复重建把 feedback 还原成 user 消息夹在 tool 结果之间 → `well_formed_tool_pairs` debug_assert 失败 / wire 配对破坏 | `agent/turn.rs:2115-2130` + `shadow-cli/src/run.rs:838,882` |
| N2 | **P2** | `pre_tool_use` rewrite 会为同一 call_id 发**两条** `ToolCall` 事件；恢复重建 `push_tool_call` 不去重 → assistant 消息含重复 call_id（provider 400），且 live store（单条·原始参数）与恢复前缀（两条）不一致 | `agent/turn.rs:1473-1497`、`turn.rs:1032-1053` + `shadow-cli/src/run.rs:970-981` |
| N3 | P3 | `backfill_hook_denials` 按 HashMap 迭代序 push 被拒 call 的 tool_result 消息（先于幸存者执行），与事件序（按 `original_order` 排序）不一致 → live 消息序/恢复序分叉，多 call 批中被拒 call 非末位时 tool_result 顺序与 assistant 公告顺序倒置 | `agent/turn.rs:1388-1420` |
| N4 | P3 | turn 结束的 collapse staging 用**全新的** `turn_timeout` 窗口，而非首段 deadline 的剩余量 → 单回合最坏耗时达配置上限的 2 倍，与注释「never extends the turn past the configured limit」不符 | `agent/turn.rs:491-498`（对照 `:469-475`） |
| N5 | P4 | `TurnStarted.ts` 用提前捕获的 `now`，而此前注入的 `MemoryStaleReminder` 用 `self.clock.now()` → 同回合 ts 非单调（系统时钟下 notice ts 可能大于 TurnStarted ts） | `agent/turn.rs:403` vs `:407-437` |
| N6 | P4 | `child_context_for` 未克隆 232 新增的 `additional_dirs` / `additional_context` 槽；当前靠共享 sandbox gate 与 runtime base 兜住（行为 benign），但属 AG-1 同类的「新字段不回来加一行」结构缺口 | `subagent/mod.rs:528-604` |
| N7 | P4 | `apply_compaction_outcome` 在 `finish_store_replacement` 之后再设一次 `request_cache = None`（重复）；且「pre 记录 + 轮次事件重编号」逻辑在 `manual_compaction_round` 与 interactive `/compact` 手工面**各写一份** | `agent/compaction.rs:1263,1273`、`:349-357` vs `shadow-cli/src/interactive.rs:1498-1515` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| AG-1 | P1 子代理 base 裁到 6 字段 | **已修复** | base 改全量副本：`subagent/mod.rs:2341-2357`（`let base = (**context).clone();` + 注释）；生产装配守卫 `subagent/tests.rs:2048`（`test_wire_assembly_child_context_carries_inherited_faces`，走 `cli_runtime_tuned`） |
| AG-2 | P1 relay 覆写 origin + 命中即删账本 | **已修复** | relay 仅 `origin.is_none()` 才贴身份：`subagent/mod.rs:1429-1437`；账本插入即判 + 每回合清空：`agent/events.rs:190-218`、`agent/turn.rs:269`；键为记录身份指纹 `shadow-protocol/src/event.rs:95` |
| AG-3 | P1 手动 `/compact` 漏清 collapse store / 越界 panic | **已修复** | 单点收尾 `finish_store_replacement`：`agent/compaction.rs:1206-1240`；调用点 manual `:289`、partial `:478`、drain `:932`、auto `:1263`、resume `events.rs:434`；越界降级 `clamp_span_range`：`compaction/collapse.rs:216-231`，投影/drain 同源消费（`collapse.rs:251`、`compaction.rs:901`）；守卫 `agent/mod.rs:17060`（`test_manual_compact_resets_collapse_store`）、`:17092` |
| AG-4 | P2 staging 无「已 stage」判定 | **已修复** | 候选与已 staged 区间做重叠过滤：`agent/compaction.rs:782-800` |
| AG-5 | P2 span 坐标只清不改 | **已修复** | `remap_after_rebuild`（`compaction/collapse.rs:100-118`，调用 `agent/turn.rs:722`）+ `shift_after_removals`（`collapse.rs:121-133`，调用 `agent/turn.rs:286`）；prune 现回传下标 `context/mod.rs:330` |
| AG-6 | P2 026 user 角色注入不可达 / 死 API | **已变更（合约归真）** | 死 helper 退役：`subagent/mod.rs:2063-2069`；026 措辞改 tool 角色 tool_result：`specs/shadow-026-subagents.spec.md:12,27-32` |
| AG-7 | P3 去重键/游标用 ts 且注释漂移 | **已修复** | 键改记录身份（attribution+ts+payload）：`shadow-protocol/src/event.rs:95-110`；relay 游标改严格 `<` 且以身份键判重：`subagent/mod.rs:1410-1450`；注释同源更新 `:1668-1675` |
| AG-8 | P3 陈旧 doc 注释 | **已修复** | 全仓已无 `replace_last_user_message` / `replace_last_role_body` / “text body of the LAST” 字样；`ctx_snapshot` 文档干净（`agent/mod.rs:1283-1289`） |
| AG-9 | P3 `parent_envelope` 时钟不同源 | **已修复** | 改用 `self.clock.now()`：`agent/events.rs:393-405`（注释显式记 AG-9） |
| AG-10 | P3 注入通道未过 033 清洗 | **已修复** | hook stdout：`agent/hooks.rs:705`；stop/subagent_stop/post_tool_use 注入：`agent/turn.rs:2103,2796`；惰性指令：`shadow-instructions/src/lazy.rs:284,341`；记忆召回：`shadow-core/src/memory/mod.rs:129` |
| AG-11 | P4 `ControlCommand` 零消费者 | **已修复** | 枚举退役：`agent/mod.rs:67-72`（附 002 退役说明） |
| AG-12 | P4 标题输入逆序 | **已修复** | 改为时序正序 + 从头部截断：`agent/title.rs:34-58`（注释显式记 AG-12）；测试 `title.rs:158` |

**旧 finding 仍存在：0 条**（AG-6 属「合约文本与实现归真」，非缺陷残留）。

## 2. 本轮新发现

### N1（P2）post_tool_use feedback 夹在批内 tool_result 之间 → 恢复重建破坏 tool 配对

**位置**：`agent/turn.rs:2115-2130`（发射）+ `shadow-cli/src/run.rs:838`（还原）、`run.rs:880-883`（不变量断言）。

`emit_outcome_results` 对每个 outcome 先发 `ToolResult`，再在 hook 返回 `Feedback` 时用 `emit_event_unhooked` 发一条 `HookContextInjected { hook: "post_tool_use" }`：

```rust
// turn.rs:2115-2130
self.emit_event_unhooked(events, Event { kind: EventKind::HookContextInjected { hook: "post_tool_use"... } });
```

live 侧 feedback 被**附加进 tool_result 消息正文**（`turn.rs:2195-2240`），store 合法；但事件序列里 `HookContextInjected` 落在同一批多个 `ToolResult` **中间**（1 个 call 一段：`ToolResult1, HookContextInjected, ToolResult2`）。恢复面 `reconstruct_messages_stamped` 通过通用访问器 `kind.injected_reminder_text()`（`run.rs:838`；实现含 `HookContextInjected`，`shadow-protocol/src/event.rs:1229-1237`）把它还原成一条 **user** 消息，于是重建出的消息序为 `assistant(tool_calls) → tool → user → tool`。`well_formed_tool_pairs`（`run.rs:999-1013`，用 `take_while(role=="tool")` 只认连续 tool 段）在第二个 tool 结果被 user 隔开时判定 call2 未配对 → `debug_assert!`（`run.rs:880-883`）在 debug 构建下 panic；release 下发出配对不合法的 wire。

**可达性**：需要 `post_tool_use` hook 返回 feedback，且一次 assistant 公告 ≥2 个工具调用、feedback 落在非末位 call。当前测试只覆盖「单段」注入（`run.rs:11109` `test_resume_replays_every_injected_channel` 全为独立注入事件，不含工具回合），故未暴露。发射点注释（`turn.rs:2111-2114`）已明确记「live 形状是 tool 附着、恢复形状是 user 面」的**形状**分叉，但未记录由此产生的**配对**后果。

**建议**：post_tool_use 的 feedback 不进通用「注入提醒」还原臂——恢复时把它并入对应 tool_result 消息正文（与 live 同形），或将其 `HookContextInjected` 事件标注为「tool 附着面」而在 `injected_reminder_text` 中排除、由 `ToolResult` 重建时按 call_id 合并。二者取一，并把该恢复序纳入 `well_formed_tool_pairs` 的测试面。

### N2（P2）pre_tool_use rewrite 双 ToolCall 事件 → 恢复出重复 call_id + 前缀分叉

**位置**：`agent/turn.rs:1473-1497`（rewrite 补发事件）、`turn.rs:1032-1053`（assistant 消息用原始参数）+ `shadow-cli/src/run.rs:970-981`（`push_tool_call` 追加不去重）。

`emit_call_with_verdict` 对 rewrite 决策在同一 call_id 上补发第二条 `ToolCall`（契约 163 F3，wire 可见且持久化）：

```rust
// turn.rs:1473-1497
HookVerdict::Rewrite(input) => { self.emit_event(events, Event { kind: EventKind::ToolCall { call_id: call.call_id.clone(), arguments: input.clone() ... } }).await; Some(HookVerdict::Rewrite(input)) }
```

live 侧 assistant 消息在 `drive_turn` 用 `phase.tool_calls` 的**原始参数**构造并 push（`turn.rs:1032-1053`），rewrite 只改执行用的副本；但恢复面把两条 `ToolCall` 都 `push_tool_call` 进同一 pending 段（`run.rs:970-981`），`resolved_call_ids` 只按 id 判「已解决」，不做去重（`run.rs:725`）→ 重建出的 `assistant_tool_calls` 含**两条同 id、不同参数**的调用。后果：(a) Anthropic/OpenAI 对同一 assistant 消息内重复 `tool_call` id 通常直接 400；(b) 即便 provider 容忍，恢复前缀与 live 前缀字节不一致（契约 036/005 缓存前缀法）。

**建议**：rewrite 的补发事件应可被恢复面识别为「同一 call 的参数修订」——`push_tool_call` 按 id 覆盖（保留最后一条）而不是追加；或恢复时对同一 pending 段内重复 id 取末条。同时明确 live assistant 消息应携带**实际执行参数**还是原始参数，二者择一并让事件序与消息序一致。

### N3（P3）被拒 call 的 tool_result 消息按 HashMap 序 push，与事件序/恢复序分叉

**位置**：`agent/turn.rs:1388-1420`。

`backfill_hook_denials` 在幸存者执行**之前**就被调用；它对 `hook_denials`（`HashMap`）迭代 push 被拒 call 的 tool_result 消息（`turn.rs:1399-1401`），只有**事件**发射被 `sort_by_key(original_order)` 排过序（`turn.rs:1409`）：

```rust
for (call_id, reason) in hook_denials.iter() { ... self.messages.push(ChatMessage::tool_result(call_id.clone(), text.clone())); ... }
```

于是当「被拒 call 在原序中位于某幸存 call 之后」时，live 消息序为 `[denied, survivor_result]` 而 assistant 公告序为 `[survivor, denied]`；恢复面按事件序（`original_order`，`run.rs:856` 的 `ToolResult` 臂）重建则得到相反顺序 → live/恢复前缀分叉。Anthropic 适配器把连续 tool 消息按**消息序**合成 tool_result 块（`shadow-provider/src/anthropic/mod.rs:1205-1226`），顺序敏感度需 provider 侧确认（**待核实**：是否 400）。现有测试 `test_pre_tool_use_hook_deny_keeps_surviving_batch`（`agent/mod.rs:14458`）恰好是「被拒在前」，未覆盖倒置。

**建议**：`backfill_hook_denials` 先收集被拒结果、按 `original_order` 排序后再 push 消息（与事件发射同序），或干脆把所有结果（含幸存者）在批尾统一按原序落消息。

### N4（P3）staging 用全新 timeout 窗口，单回合可跑到 turn_timeout 的 2 倍

**位置**：`agent/turn.rs:491-498`（对照 `:469-475`）。

`drive_turn` 被 `tokio::time::timeout(limit, ...)` 包裹一次；成功后 turn 结束前的 `collapse_stage_at_boundary` 又用**同一 `limit` 另起一个** `tokio::time::timeout`：

```rust
// turn.rs:469-475
Some(limit) => tokio::time::timeout(limit, self.drive_turn(...)).await,
// turn.rs:491-498
let staged = if let Some(limit) = self.turn_timeout { tokio::time::timeout(limit, self.collapse_stage_at_boundary()).await.is_ok() } else { ... };
```

第一段 deadline 的已耗时不参与第二段计算，故最坏总耗时 = 2×`turn_timeout`；注释「it sits INSIDE the same whole-turn wall clock … never extends the turn past the configured limit」与实际不符（契约 038/143/200 的意图是同一墙钟）。

**建议**：用一个 deadline 贯穿 —— 记录 `drive_turn` 的剩余预算，或把 staging 放进同一 `timeout` 的 future 内（`async { drive_turn().await?; collapse_stage_at_boundary().await; }`）。

### N5（P4）`TurnStarted.ts` 提前捕获导致同回合 ts 非单调

**位置**：`agent/turn.rs:403`（`let now = self.clock.now();`）vs `:407-437`。

`now` 在 memory stale notice 注入**之前**捕获，而 notice 走 `emit_tail_injection` 用 `self.clock.now()`（`:407-424`）；`TurnStarted` 随后用旧 `now`（`:425-437`）。事件 seq 递增（notice 在 TurnStarted 前），但 ts 在系统时钟下可能出现 notice.ts ≥ TurnStarted.ts（即序列上 ts 回跳）。AG-9 的修复正是为了同回合 ts 单调性（`events.rs:396-402`），此处与之相抵。

**建议**：`TurnStarted` 直接用 `self.clock.now()`，或把 `let now` 移到 notice 注入之后。

### N6（P4）`child_context_for` 未克隆 232 的 `additional_dirs` / `additional_context` 槽

**位置**：`subagent/mod.rs:528-604`。

`base` 已改为父上下文全量副本（AG-1 修复），但 `child_context_for` 仍是**逐字段**克隆子 ToolContext；克隆列表含 ssh/web_search/file_history/lsp_edit/approval/project_context 等，**不含** 232 新增的 `additional_dirs` / `additional_context`（`subagent/mod.rs:534-600`）。当前行为 benign：子前缀由 `compose_child_prefix` 读 runtime `base.additional_context`（`:1147`，与父共享 Arc），沙箱准入由共享的 `CoreSandboxGate` 持有自己的槽（`shadow-cli/src/add_dir.rs:630`）。但 core 测试 `test_child_context_sees_additional_dirs`（`agent/mod.rs:9838`）只验证 `ToolContext::clone` 的共享语义，**未验证 `child_context_for`**，属 AG-1 同类「新字段不回来加一行」的结构缺口。

**建议**：`child_context_for` 显式克隆两槽（与其它会话能力同列），并补一条走 `child_context_for` 的断言，把「子代理槽现读」的承诺落到实际构造点。

### N7（P4）收尾/重编号逻辑重复

**位置**：`apply_compaction_outcome` 在 `finish_store_replacement`（`compaction.rs:1263`）之后又设一次 `request_cache = None`（`compaction.rs:1273`，helper `:1219` 已设）；且「pre 记录 + 轮次事件重编号」逻辑在 `manual_compaction_round`（`compaction.rs:349-357`）与 interactive `/compact`（`shadow-cli/src/interactive.rs:1498-1515`）各写一份。

**建议**：抽一个 `renumber_behind(events, base)` 单源助手（与 229 的 `announce_manual_compaction` 同批纪律），interactive/rpc/sdk 三面共用；删掉多余的 `request_cache = None`。

## 3. 性能优化建议（每回合循环、分配、clone、前缀指纹、IO）

1. **`emit_event` 在装了 hooks 时对每个事件克隆 `kind` + `turn_id`**（`events.rs:111-126`）。流式 `TextDelta`/`ReasoningDelta` 的 `hook_face_for` 恒为 `None`（`hooks.rs:229-280`），却仍付一次 `EventKind`（含 String）与 turn_id 克隆、一次 `dispatch_hooks` 读锁 + Arc 克隆。建议先对 `&event.kind` 做 `hook_face_for` 判定，`None` 则跳过克隆与派发——`test_wire_prefix_stable*` 不受影响，纯热路径收益。
2. **`emit_event_unhooked` 每事件两次 `event.clone()`**（`events.rs:143-155`：bus 投影 clone + mirror clone）。无 bus 订阅者时（headless `run`）bus clone 纯浪费；可仿 `DebugTraceTx::send`（`events.rs:50-52`）在 `receiver_count()==0` 时跳过一次克隆。
3. **`schema_bytes()` 每次调用克隆 memo Vec，`tools_from_schema` 每 provider 阶段 `serde_json::from_slice` 重新解析**（`turn.rs:1096,2917,2996-3008,3010-3012`）。工具表较大时每阶段 O(schema) 解析 + 克隆。建议 `schema_memo` 直接缓存**解析后的** `Vec<serde_json::Value>`（与序列化字节并列），`tools_from_schema` 克隆该 Vec 或按 `Arc<[Value]>` 共享。（`run_provider_phase` 取 schema：`turn.rs:1096`）
4. **`subagent_record_key` 每个交付面重序列化 `EventKind`**（`shadow-protocol/src/event.rs:95-110`，注释自认 2-3 次/记录）。含大 tool_result 正文的记录会被反复 `serde_json::to_vec`。建议在首次交付时把 key 缓存进转发侧的 `HashSet`（键→记录），或协议层给子代理记录带一个进程内 `record_id`（不上升 wire schema）。
5. **`conversation_tail_hash` 每次 `prefix_fingerprint` 对末条消息 `serde_json::to_vec`**（`turn.rs:3065-3070`）；末条常是大 tool_result / 图片 parts。可用其 `display_text()` 或长度+角色+首尾片段的轻量指纹替代（仍满足 051 的尾部漂移信号）。
6. **`emit_tail_injection` 每次注入都 `publish_ctx_snapshot()`**（`turn.rs:2726-2746`）；一个回合的 LSP/文件变更/排队提示可能逐条触发全量 `estimate_tokens_messages`。可批量注入后发布一次。

## 4. 易用性优化建议（中断、错误信息、诊断）

1. N1/N2 若命中，恢复期是**静默错误或 debug panic**：建议在 `reconstruct_messages_stamped` 的 `well_formed_tool_pairs` 失败路径上，除 `debug_assert` 外补一条**可观测警告**（release 也能暴露），并把「重复 call_id」纳入同一守卫（`run.rs:999`）。
2. N4 的 2× 墙钟会让 `turn_timeout` 的语义含糊；修好后建议在 `TurnCompleted.failure` 或诊断行里区分「provider 阶段超时」与「staging 超时」，当前二者都归为 `interrupted`（`turn.rs:502,506`），operator 无法定位。
3. `tools_from_schema` 解析失败时静默回退 `self.registry.schema()`（`turn.rs:3011`）——应至少 `tracing::warn!`，否则 schema memo 损坏永远不可见。
4. `fire_host_event` 只上报**首条**失败（`hooks.rs:898-916`），多 hook 同败时后续被吞。若为刻意（见 232 记录），建议把其余失败计入 trail 汇总，便于 `--debug` 定位。

## 5. 稳定性优化建议（竞态、超时、恢复、平台差异）

1. N2/N1 都是「恢复路径与 live 路径字节不一致」类缺陷：建议在 `seed_from_store`（`shadow-cli/src/run.rs:485-505`）对重建结果与事件序做一次一致性自检（工具配对 + 无重复 call_id + 无 user 夹层），失败即警告而非静默。
2. `collapse_stage_at_boundary` 的 staging 请求未在流式循环中响应 cancel（`agent/compaction.rs:861-883` 的 `request_span_summary` 只在**每次尝试之间**检查 `is_cancelled`，`compaction.rs:835-836`）。长 streaming 摘要会拖住中断响应；建议在 chunk 循环内也加入取消检查（与 `run_provider_phase` 的 197 形状对齐）。
3. `emit_event` 的 `hooks_installed()` 与 `dispatch_hooks` 内的 `slot_read` 是两次独立读锁（`events.rs:118`、`hooks.rs:531`）；虽然读锁重入无害，但 `swap_hooks`（写锁，`hooks.rs:999-1004`）与派发之间存在非原子窗口：一个事件可能用旧 runner 判定「有 hooks」却用新 runner 派发。幂等面（空 runner = no-op）使其当前无害，建议注释点明或单次持有。
4. N5 的 ts 非单调会波及按 ts 排序/去重的消费面（211 run-log、187 归因展示）。修好即可消除隐患。
5. `child_context_for`（N6）与 `additional_dirs` 的共享语义依赖「sandbox gate 自己持槽」这一间接耦合；若未来 gate 构造点变更，子代理隔离域会静默缩水。建议按 N6 显式克隆 + 断言。

## 6. 通过的检查项

- **红线：缓存前缀稳定（005/039/062/190）**：`set_system_prompt` 首写冻结（`context/mod.rs:461-467`），`toolset_changed_rebuild` 是唯一替换路径且同步清 schema memo（`agent/mod.rs:1270-1273`），`prefix_fingerprint` 五 section 与 wire 前缀同源（`turn.rs:3047-3062`），`request_cache` 每回合重置（`turn.rs:292`）。所有新增增量通道（172 惰性、174 todo、184 hook、204 LSP、225 文件变更、224 排队提示、180 stale）均为**尾部追加或显式重建**，无一条改动已冻结前缀；collapse 只投影请求视图不改 store（`collapse.rs:236-278`、`turn.rs:2968-2976`）。
- **红线：单源纪律**：`next_seq`/`next_seq_at`（`mod.rs:669-680`）、`emit_event` 发射锚、`hook_face_for` 对 `EventKind` 穷尽 match（`hooks.rs:213-293`，新增 232 `WorkspaceDirsChanged`/227 `LuaRunReport`/232 `DirAdded` 映射均显式表态）、`finish_store_replacement`（AG-3 修复后的 store 替换单点）、`subagent_record_key` 去重键单源。
- **红线：禁 unwrap/todo!/占位**：agent 生产段（mod 生产 1-1640、turn 1-3072、compaction/events/hooks/title 全部）零 `unwrap()`/`todo!()`/`unimplemented!()`；`panic!` 全部落在 `#[cfg(test)]`（`mod.rs:1642+`）；`expect` 仅锁获取与 `TempDirGuard::new`（测试工具）；subagent/mod.rs 生产段同样为零（仅锁 `expect`）。无 `unsafe`。
- **红线：lint 不放宽**：agent 面**无 file 级 `#![allow]`/`#![expect]`**；item 级 `#[expect]/#[allow]` 均带 reason（`mod.rs:298` 结构守卫、`turn.rs:252/757/1086/1499/2058`、`hooks.rs:521`、`compaction.rs:519`）。
- **中断/超时（048/153/197）**：`CancelFlag` epoch-guarded、`wait_cancelled`、`CANCEL_UNWIND_GRACE`、`CompletionWitness` 抢救、未完成调用回填 "interrupted by user"，`execute_tool_calls` 的 `select!{biased; wait_cancelled}` 保证中断优先于工具完成/启动事件。
- **子代理边界与预算（148/187/188/208/209/215）**：`child_may_spawn` 单源、`FailedWithRecords`、`attribute_tail` 不覆写已有 origin、双预算（报告/载荷）、`live_forwarded` 每回合清空。
- **压缩面（027/102/104/173/181/198/199/200/201）**：熔断、只压 sent 前缀 + `restore_unsent`、`rebuild_head_len`、`usage_anchor` 在重建/位移处丢弃、198 臂序、229 的 manual pre_compact 与 Compaction 事件同 id、`finish_store_replacement` 单点收尾、`clamp_span_range` 越界降级。
- **hooks 面（163/184/229）**：`post_tool_use`/`subagent_stop` awaited 反馈、`stop` continuation 环路 + `STOP_CONTINUATION_CAP`、`post_tool_batch` 每批恰一次、`TaskCreated/TaskCompleted` 仅 built-in 且仅状态迁移、`FileChanged` 每变更文件、`UserPromptExpansion` 先于 `UserPromptSubmit`；注入体全部过 033 清洗。

## 7. 建议优先级

1. **N2**（P2）：rewrite 双 ToolCall → 恢复重复 call_id + 前缀分叉。修法小（`push_tool_call` 按 id 覆盖或恢复去重），影响 provider 400。
2. **N1**（P2）：post_tool_use feedback 批内夹层 → 恢复配对破坏 / debug panic。修法与 N2 同族（恢复面按 call_id 归并 feedback）。
3. **N3**（P3）：被拒 call 消息序 —— 按 `original_order` 排序后再 push，顺带补倒置序测试。
4. **N4**（P3）：staging 共用 deadline，消除 2× 墙钟与注释漂移。
5. **性能 1-4**（§3）：打点集中、收益随回合/事件数线性，建议合并成一小批（hooks 侧的 `hook_face_for` 预判 + `emit_event_unhooked` 跳空克隆最划算）。
6. **N5 + N6 + N7**（P4）：ts 单调、子代理槽克隆、收尾/重编号单源，可与 §4/§5 的注释与自检项合并清理。

> 覆盖边界：`mod.rs` 生产段（1-1640）逐段读关键面，1.8 万行测试段仅核对守卫语义与位置；`subagent/mod.rs` 只做装配/转发/去重/预算的高层核对（结论已并入 AG-1/AG-2/AG-7）；`src/tools`、`src/context`、`src/compaction`、`src/prompt` 仅引用其被 agent 依赖的函数。N1/N2/N3 涉及 `shadow-cli/src/run.rs` 的恢复面（跨 crate 消费点），已按「只核对装配/消费点」口径纳入。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：002 的事件模型/控制面、cancel epoch、compaction 驱动、hooks 派发四条主干与合约一致且生产可达；本模块的设计面差距只有两处「设计源有、实现无同名物」——prd §7.6 的 `InitialContextInjection` 语义全仓零术语（等价面待核实）、core/CLAUDE.md 登记的 footer break 即时反馈仍为「待定夺」；另 prd §1.3/roadmap 的并行扇出条目陈旧（与 subagent 面同一处，见该报告 §8）。

### 8.1 逐条差距表

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据（file:line） |
| --- | --- | --- | --- | --- |
| `specs/shadow-002-core-loop.spec.md:16` | 类型化事件流定义于 `shadow-protocol` | 已实现（`turn_started`/`text_delta`/`tool_call`/`tool_result`/`permission_request`/`compaction`/`subagent_start`/`subagent_stop` 均在 `EventKind`） | 一致 | `shadow-protocol/src/event.rs`（`EventKind` 全表）；`specs/shadow-002-core-loop.spec.md:16` |
| `specs/shadow-002-core-loop.spec.md:17-19`（AG-11 修订） | 控制面 by 方法面：`inject` / `cancel` / `reset` / `steer` | 四方法均在：`inject`（`events.rs:268`）、`cancel`（`mod.rs:1154`）、`reset`（`mod.rs:1179`）、`steer`（`mod.rs:1205`） | 一致 | `agent/events.rs:268`；`agent/mod.rs:1154,1179,1205`；`specs/shadow-002-core-loop.spec.md:18-19` |
| `specs/shadow-002-core-loop.spec.md:11-15` | 对话状态机 + 工具编排 + 流式事件；不感知厂商差异 | 已实现：`run_turn` / `drive_turn` / `run_provider_phase` | 一致 | `agent/turn.rs:256,761`；`specs/shadow-002-core-loop.spec.md:11` |
| `specs/shadow-002-core-loop.spec.md:100-104`（048/153/197） | cancel 超时中止回合 + 中断标记 | 已实现：`CancelFlag` epoch-guarded + `select!{biased}` 中断优先 + `CANCEL_UNWIND_GRACE` 抢救 | 一致 | `agent/mod.rs:205,276`；`agent/turn.rs` `select!` 中断臂（`turn.rs:1123` 等）；`specs/shadow-002-core-loop.spec.md:100` |
| `doc/prd.md:589`（§7.6 压缩驱动） | 压缩一等公民轮次 + Pre/PostCompact hooks + 分析事件（strategy/trigger/reason/phase） | 已实现（压缩回合、hooks、Compaction 事件、熔断/partial/auto 三臂） | 一致 | `agent/turn.rs:438-443`；`agent/compaction.rs`；`agent/hooks.rs:137,148,167,173` |
| `doc/prd.md:589`（§7.6 `InitialContextInjection`） | 压缩前/手动 `DoNotInject`（下轮全量重建）与轮中 `BeforeLastUserMessage` 两语义 | 全仓无该术语 / 该枚举（`grep InitialContextInjection\|DoNotInject\|BeforeLastUserMessage` 仅命中 prd 两处）；shadow 以 collapse 投影 + 会话重建承载，是否等价**无法静态确认** | 待核实 | `doc/prd.md:173,589`；全仓 grep 零生产命中（对照 `compaction/collapse.rs` 投影面） |
| `agent/hooks.rs:160-178`（163/184/229） | 全 `HookEvent` 穷尽映射 + awaited 反馈派发 | 已实现：枚举穷尽 `to_shadow_hooks` + `fire_face_awaited`（stop/post_tool_use/subagent_stop） | 一致 | `agent/hooks.rs:160-178,225`；`agent/turn.rs:368-392,982-988` |
| `crates/shadow-core/CLAUDE.md:58`（footer break 即时反馈） | 「是否给 footer 提供 break 即时反馈（hit 段变色 / alert 标记）」——候选显示增强，触及 131/020/176 | **尚未立项**；当前 footer 数字与 `CacheBreakAlert` 独立通报面已落地，但「即时反馈」未实现 | 待定夺 | `crates/shadow-core/CLAUDE.md:37-59`（`已知设计语义` 节，`:58` 待定夺行） |
| `doc/prd.md:55,301,953` | 并行子代理扇出列为 non-goal / roadmap | 188 已实现，prd 未回改 | 文档未回改 | `doc/prd.md:55,301,953`（与 `doc/review/shadow-core-subagent.md` §8 同源） |
| `specs/shadow-002-core-loop.spec.md:18`（AG-11） | 进程内 `ControlCommand` 枚举零消费者 → 退役 | 已退役，公共导出同撤 | 一致 | `agent/mod.rs:67-72`；`specs/shadow-002-core-loop.spec.md:18-21` |

### 8.2 明确 deferred / excluded（非差距）

| 项 | 出处 | 说明 |
| --- | --- | --- |
| footer break 即时反馈 | `crates/shadow-core/CLAUDE.md:58` | 候选显示增强，未立项；动手前须走机制对比 + 用户定夺（登记为待定夺，非缺陷） |
| `InitialContextInjection` 语义 | `doc/prd.md:589` | prd 描述 codex 语义，shadow 以 collapse 投影/重建承载；等价性待核实（登记为待核实） |
| `ControlCommand` 进程内类型化壳 | `specs/shadow-002-core-loop.spec.md:18` | 死面已退役，非差距 |
| prd roadmap（IDE/RBAC/插件市场等） | `doc/prd.md:953` | 远期范围，非本轮 |
| 排空/轮次重编号单源清理（N7） | 本报告 §2 N7 | 卫生项，非设计缺口 |
