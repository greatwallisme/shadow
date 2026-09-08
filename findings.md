# Findings: subagent 可观测性调研

## shadow 侧（Phase 1，证据均 HEAD 47820be）

### A. TUI 运行期显示（问 1）
- `SubagentStart` → 时间线插入 notice 行 `Subagent started: {agent_name} ({subagent_id})`；`SubagentStop` → `Subagent finished: {subagent_id} ok={ok}`（crates/shadow-tui/src/render/mod.rs:1688-1697, 1786-1790）
- `task` 工具块：标题 "Task" + description 参数摘要（render/mod.rs:1084, 1109），与普通工具块同型
- **无**：运行中 subagent 列表/计数、运行时长（elapsed）、subagent 当前动作 spinner、后台化/展开面
- 时点缺陷：事件 drain 发生在 `task` 工具**完成后**（crates/shadow-core/src/agent/mod.rs:3024-3034，`TaskRunner::drain_events` 批量取出）。即 subagent 运行期间父循环阻塞在工具 await 上，start notice 与子文本都是**结束后**才一次性渲染——运行中用户只看到 task 工具块 pending
- TUI `apply()` 完全不读 `turn_id`（grep 全文件仅测试 fixture 出现），子回合 TextDelta/ToolCall 与父回合文本在时间线上**无视觉区分**

### B. Session 日志（问 2）
- wire 事件：`SubagentStart{agent_name, subagent_id}` / `SubagentStop{subagent_id, ok}`（crates/shadow-protocol/src/event.rs:168-174）；审计投影含 subagent 生命周期（event.rs:499-513，contract 049 单源）
- 子 agent 全部事件（TextDelta/ToolCall/ToolResult/Error）以 `turn_id = subagent_id`（uuid v7）extend 进父事件流落盘（crates/shadow-core/src/subagent/mod.rs:276-310, 381-445）
- 可追溯性结论：**具备**。凭父 session JSONL 单文件可重建：哪个 agent（agent_name）→ 何时开始（start ts）→ 做了哪些调用（同 turn_id 的 ToolCall/ToolResult）→ 何时结束（stop ts）→ 成败（ok）；时长 = start/stop ts 差
- 无独立 sidechain 文件：子对话内联父 JSONL；无进度/心跳事件（运行中无增量可见性）；token 用量无 per-subagent 记录（TurnUsage 归属不分 turn_id）
- v1 单并发：one child at a time, no parallel fan-out（crates/shadow-core/src/subagent/mod.rs:8）；hook `agent` 同步 spawn 走 block_in_place 嵌套 runtime（crates/shadow-cli/src/run.rs:1540-1567）

### C. 三家对比（Phase 2）

#### pi（earendil-works/pi，TS/Bun）
- **内核无原生 subagent**：usage.md:304 明文排除；官方 examples 扩展 `subagent/index.ts`（1033 行）= 子进程方案
- 子 agent = 独立 pi 进程 `--mode json -p --no-session`（index.ts:300）：**无子会话文件**，全部痕迹嵌父 JSONL 单条 toolResult.details
- 并发 cap：MAX_PARALLEL_TASKS=8 / MAX_CONCURRENCY=4（index.ts:33-34）；聚合状态行 `N/M done, K running`（index.ts:633）
- TUI：单任务 60 字符预览 + parallel 每任务一行 `─── agent名 ⏳/✓/✗`（index.ts:945-952）；**无耗时显示**（grep elapsed/duration 零命中）；usage 行只有 turns/tokens/cost/ctx/model（index.ts:57-68）
- 运行中间态经 onUpdate 进 TUI 但**不落盘**；落盘只有最终 toolResult（agent-session.ts:640-657）
- 可追溯性：details 内嵌完整子消息序列可重建内容，但**无起止事件词汇**，耗时只能靠 entry timestamp 差分；details 一旦被裁剪子痕迹全失
- harness lanes（subagents 正式设计）文档先行，`createLane` 抛 HarnessNotImplemented（agent-harness.ts:447-449）

#### codex（Rust，HEAD 902bd9e）
- **原生 subagent 两代**：multi_agent_v1（默认开，spawn/send_input/wait/close/resume 五工具）+ v2（默认关，路径寻址+加密邮件+list/followup）；深度限制报错 "Agent depth limit reached. Solve the task yourself."
- **一 thread 一 rollout 文件** `rollout-<ts>-<thread_id>.jsonl`；父子三层冗余关联：①子 SessionMeta.parent_thread_id/source=SubAgent{parent,depth,agent_path,nickname,role} ②父事件 receiver_thread_ids ③SQLite thread_spawn_edges 表
- 事件词汇：collab_agent_spawn_begin/end 等 10 个 EventMsg——**全部 transient 不落盘**（rollout/policy.rs:126-131）；落盘面=ItemStarted/ItemCompleted 携带 TurnItem::CollabAgentToolCall（status/agents_states/started_at_ms/completed_at_ms）
- TUI 三面：①历史行 `• Spawned Robie [explorer] (gpt-5 high)` + `└` 详情 ②`/agent` 面板列 running + 最近 3 行活动预览 ③Alt+←/→ 切换 agent 视图，footer 显示当前 agent
- **TUI 无耗时上屏**（elapsed/duration grep 零命中；时间戳只在事件字段里）
- 事后重建：专职 `rollout-trace` crate 重放 rollout → InteractionEdge{source,target,started_at_ms,ended_at_ms}，live 写入与离线重放同 schema
- 缺口：spawn 边最终对账依赖 SQLite（纯 JSONL 只有单向 parent 声明）；begin/end 事件流在文件里不存在

#### claude code（ccb 单源 monorepo，重组 TS）
- **默认后台优先**：run_in_background 默认 true（AgentTool.tsx:182-187）；2 秒即示 `(ctrl+b to run in background)`；launch 即回 `Backgrounded agent (↓ to manage · ctrl+o to expand)`
- TUI 并发呈现：分组行 `Running N agents…`（UI.tsx:948-966）+ 每 agent 一行树形 `└─ {type} ({desc}) · N tool uses · X tokens`（AgentProgressLine.tsx:72-94）+ 最近活动描述（collapseReadSearch 折叠 `Searching for 3 patterns, reading 2 files…`）；最多 3 条进度消息（MAX_PROGRESS_MESSAGES_TO_SHOW=3）
- elapsed：进度行无秒表；完成后 `Done (N tool uses · X tokens · {duration})`（UI.tsx:408-414）；详情面板才有实时秒表（AsyncAgentDetailDialog）
- 生命周期通知：完成注入 `<task-notification>` 含 usage{total_tokens,tool_uses,duration_ms} 进父回合（localAgentTask.tsx:316-344）
- 日志：**子代理独立 sidechain 文件** `<sessionId>/subagents/agent-<id>.jsonl` + meta.json sidecar（sessionPaths.ts:79-90）；每条带 isSidechain/agentId/parentUuid 三字段（logsTypes.ts:237-247）
- **进度不落盘**：progress 类型定性 ephemeral 禁入 JSONL（sessionStoragePredicates.ts:16-28，历史上曾致链分叉事故）；落盘只保留可重放对话本体 + 周期性 task-summary（每 min(5步,2min)）
- 可追溯：glob agent-*.jsonl 即枚举全部子代理，链可完整重建

### D. 纠错（对 Phase 1 B 节的修正）

- **子事件归因是位置推断而非字段归因**：drain 时 `event.turn_id = turn_id.to_string()` 把子事件 turn_id **覆写为父回合 id**（crates/shadow-core/src/agent/mod.rs:3024-3034）；subagent run() 内先写的 turn_id=subagent_id（subagent/mod.rs:281）被覆盖。子 ToolCall/TextDelta 在 JSONL 里只靠「夹在 SubagentStart/Stop 之间」的位置归属，无字段级 subagent_id。
- 推论：v1 串行下可追溯成立，但**并行扇出下位置归因立即失效**（事件交错）；这是扇出前置阻塞项。
- **递归深度无守卫**：默认 spec 不限制 allowed_tools → 子注册表含 `task` 工具本身（subagent/mod.rs:250-256），子可再 spawn 孙代；max_turns 默认 1 只限单回合数不限 spawn 链深。codex 有深度报错，shadow 无——稳定性缺口。
- 子 TextDelta 经预算帽后进入父事件流，TUI apply() 不分 turn_id → 子文本与父文本在时间线上混排无视觉归属（render/mod.rs:1558-1585）。

