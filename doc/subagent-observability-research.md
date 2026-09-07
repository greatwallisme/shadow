# subagent 可观测性与机制调研（2026-09-07，HEAD 47820be）

> 调研三问：shadow subagent 的 TUI 显示 / session 日志可追溯性 / 与 claude code、codex、pi 对比。
> 全部证据为当日源码取证（file:line），参考版本：CC ccb 重组 TS 源、codex 902bd9e、pi 主干 + 官方 subagent 扩展。

## 一、shadow 现状

### 1.1 TUI 运行期显示

subagent 运行期间，TUI 只显示一个 pending 的 `task` 工具块（标题 "Task" + description 参数摘要，`crates/shadow-tui/src/render/mod.rs:1084,1109`）。两条 notice 行在**事后**才出现：

- `Subagent started: {agent_name} ({subagent_id})` — render/mod.rs:1688-1692
- `Subagent finished: {subagent_id} ok={ok}` — render/mod.rs:1694-1697, 1786-1790

「事后」的根因：父循环在 `task` 工具**完成后**才从 runner 批量 drain 子事件（`crates/shadow-core/src/agent/mod.rs:3024-3034`，`TaskRunner::drain_events`，`crates/shadow-core/src/subagent/mod.rs:600-606`）。subagent 运行中父循环阻塞在工具 await 上，用户看不到列表、耗时、当前动作——**三问的回答均为「否」**。

另：TUI 的 `apply()` 完全不读 `turn_id`（grep 全文件仅测试 fixture 出现），子回合文本与父文本混排无视觉区分。

### 1.2 Session 日志与可追溯性

- wire 事件：`SubagentStart{agent_name, subagent_id}` / `SubagentStop{subagent_id, ok}`（`crates/shadow-protocol/src/event.rs:168-174`）；审计投影含 subagent 生命周期（event.rs:499-513，contract 049 单源）。
- 子 agent 全部事件（TextDelta/ToolCall/ToolResult/Error）随批 drain 进父事件流落盘 JSONL。**但 drain 时 `event.turn_id` 被覆写为父回合 id**（agent/mod.rs:3024-3034）——子事件的 subagent 归因只靠「夹在 SubagentStart/Stop 之间」的位置推断，字段级的 subagent_id 在 start/stop 之外的事件上不存在。
- **v1 串行下可追溯成立**：单文件可重建哪个 agent、start/stop ts（时长=差值）、做了哪些调用、成败。
- 三个缺口：①并行扇出下位置归因立即失效（事件交错）——是扇出的前置阻塞项；②运行中无增量落盘（无进度/心跳事件）；③token 用量无 per-subagent 归属（TurnUsage 不分 turn_id）。

### 1.3 其他现状事实

- v1 单并发：one child at a time, no parallel fan-out（subagent/mod.rs:8；合约 026「并行扇出不进 v1」是已定决策）。
- 结果预算：1000 tokens 含 100 预留（subagent/mod.rs:25-26）。
- 继承面（shadow-148）：子循环单构造路径继承 compactor/context window/output ceiling/turn timeout。
- **递归深度无守卫**：默认 spec 不过滤 `task` 工具，子可再 spawn 孙代；max_turns 默认 1 只限回合数不限链深。codex 有深度报错（"Agent depth limit reached"），shadow 无。
- **用户纠正（2026-09-07）**：CC 公开版 subagent 工具清单不含 Agent/Task 工具——CC 实为结构性深度 1（subagent 下不可能再有 subagent）；本节其余对照不受影响。
- hook `agent` 同步 spawn 走 block_in_place + 嵌套 runtime（run.rs:1540-1567）。

## 二、三家对照

| 维度 | shadow | claude code | codex | pi |
|---|---|---|---|---|
| 原生 subagent | 有（task 工具，v1 串行） | 有（Agent/Task 工具，默认后台） | 有（v1 五工具默认开；v2 默认关） | 无（官方立场排除；扩展=子进程） |
| 并发 | 无 | 有（分组行 + 每 agent 一行） | 有（spawn/send/wait/close） | 扩展 cap 4/8 |
| 运行中可见性 | 无（只有 pending 工具块） | 每 agent 行：类型+desc+tool uses+tokens+最近活动 | `/agent` 面板列 running+最近 3 行活动 | 聚合行 `N/M done, K running` |
| 耗时显示 | 无 | 完成后 Done(duration)；面板实时秒表 | 无（时间戳只在事件字段） | 无（刻意不做） |
| 子日志形态 | 内联父 JSONL（位置归因） | **独立 sidechain 文件**+meta sidecar | **独立 rollout 文件**+三层父子关联 | 无子文件，痕迹嵌父 toolResult.details |
| 归因字段 | 无（turn_id 被覆写） | isSidechain+agentId+parentUuid | parent_thread_id+receiver_ids+SQLite 边表 | toolCallId 隐式 |
| 进度落盘 | 无 | 不落盘（ephemeral 定性）+task-summary 折中 | ItemCompleted 带起止 ms 落盘 | 不落盘 |
| 事后重建 | 串行可；并行不可 | glob 子文件即枚举，链完整 | 专职 rollout-trace reducer 重建 InteractionEdge | details 内嵌全 transcript 可重建 |

### 各家设计取向（一句话版）

- **CC**：默认后台优先 + 「磁盘即事实源」（子代理对话落独立文件，progress 定性 ephemeral 禁入 JSONL——历史上 progress 落盘曾致链分叉事故）。
- **codex**：多 agent 一等公民 + 一 thread 一文件 + 父子关系冗余三写 + 专职 trace reducer；begin/end 事件流反而定性 transient 不落盘。
- **pi**：内核零 subagent 概念，寄生在 toolResult.details 通道；单文件自包含但子 agent 无独立生命周期。

## 三、结论

1. **三问直答**：TUI 运行中不显示（只有事后 notice）；日志串行下可追溯、并行下不可（归因靠位置不靠字段）；三家对比此前未做过系统对比，本轮已完成。
2. **shadow 的真实优势**：单文件审计投影单源（contract 049）；子对话全量入盘（CC 的 progress、pi 的运行中间态都不落盘）；结果预算硬帽防注入主线。
3. **shadow 的结构性劣势**：运行中零可见性（三家都有不同程度的运行中呈现）；无并发；字段级归因缺失（三家都有）；无深度守卫（codex 有）；无耗时/用量归属（CC 完成后有 duration+tokens，pi 有 per-task usage）。
4. 若推进并行扇出，前置条件是**字段级归因**（subagent_id 贯穿子事件全程）——turn_id 覆写必须先废除。
