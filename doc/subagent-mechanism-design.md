# subagent 机制设计方案：性能 / 稳定性 / KV-cache / 可观测四维超越（2026-09-07）

> 前置调研：`doc/subagent-observability-research.md`（shadow 现状 + CC/codex/pi 三家取证，全部 file:line）。
> 本文是方案本体；合约 187/188 起草于定夺点确认后。不改代码。

## 一、四维目标对照（如何超越）

| 维度 | CC 现状 | codex 现状 | pi 现状 | shadow 目标（超越点） |
|---|---|---|---|---|
| 可观测-运行中 | 每 agent 行（type/desc/tools/tokens/最近活动），无秒表 | `/agent` 面板 + 3 行活动预览，无秒表 | `N/M done, K running`，刻意不做耗时 | **live 行含实时 elapsed + 当前工具 + tokens**（四家唯一三者齐备） |
| 可观测-日志 | 子对话独立 sidechain 文件；progress 禁入盘 | 一 thread 一文件 + 三层关联 + trace reducer | 痕迹嵌 toolResult.details，无起止词汇 | **单 JSONL + 字段级 subagent_id 归因**：一个文件重建全部子时间线（start/stop ts、工具、用量），审计投影零新增面 |
| 性能 | 并行（默认后台） | 并行（v1 五工具） | 扩展 cap 4 | 信号量有界扇出 + **子事件 live 通道**（批后 drain 变逐事件转发） |
| 稳定性 | 无深度限制（文档未见） | 深度报错 | 进程隔离 | **深度守卫默认 2**（CC 公开版实为结构性深度 1）+ 取消传播 + 兄弟隔离（一子败不炸全场） |
| KV-cache | 3 cache_control 位；子代理上下文一次性 | resume_agent 可续 | 子进程 `--no-session` 零复用 | **前缀指纹守卫**：同名 agent 组装前缀哈希进 SubagentStart，会话内漂移即告警——三家均无 |

## 二、设计原则（定案）

1. **单文件归因字段化**（不学 CC 多文件、不学 codex SQLite 边表——后者撞禁库红线）：`Event` 增附加字段 `origin: Option<Origin>`，`Origin::Subagent { subagent_id, agent_name, depth }`。wire 升版（shadow-contract 快照 + 迁移），旧会话缺字段=None 向后兼容。**废除 drain 时的 `turn_id` 覆写**（agent/mod.rs:3024-3034 的 `event.turn_id = turn_id`）——这是并行归因的前置条件。
2. **live 通道替代批 drain**：子循环事件经每子 mpsc 通道即时转发父事件流（seq 仍由父发射点统一分配，保全局序）。`drain_events` 降级为兜底快照。运行中用户即见进度；崩溃时子轨迹已增量落盘（CC/pi 运行中间态均不落盘，shadow 此处反超）。
3. **进度事件不进 LLM 上下文**（不变量 + 守卫测试）：子事件只进 TUI/JSONL，父上下文只收 1000-token 帽内最终结果——父前缀稳定性不受任何子活动影响。
4. **默认档最稳**：并发 4、深度 1（禁孙代）、结果帽 1000 不变。全部走 shadow.toml 可配。

## 三、机制清单

### D1 字段级归因（wire）
- `Event.origin` 附加字段；子循环产出的全部事件（TextDelta/ToolCall/ToolResult/Error/Usage）由 subagent runtime 打标。
- 序列化：`origin: {"subagent_id": "...", "agent_name": "...", "depth": 1}`；缺省 None 不落。
- 可追溯验收：并行扇出交错流中，按 `origin.subagent_id` 过滤可逐子重建「何时开始（start ts）/做了什么（工具序列）/何时结束（stop ts）/时长/用量」——单文件完成 CC 需 glob 子文件、codex 需 trace reducer 才能做的事。

### D2 live 转发（性能+可观测）
- `SubagentRuntime::run` 改为持 `mpsc::Sender<Event>`；`run_child` 每回合产出即 send，父循环 select 收信转发 `emit_event`。
- 父 `task` 工具 await 的是 JoinHandle，不再持有整段事件缓冲。

### D3 落盘策略（待定夺 2）
- 落盘：`SubagentStart` / `SubagentStop` / `SubagentUsage`（stop 时一次性）——审计投影已含前两者（contract 049），usage 增补。
- 不落盘：逐 delta 进度（TUI live-only）。理由：CC progress 落盘曾致链分叉事故；pi 运行态不落盘；折中=stop 携带完整用量里程碑。

### D4 TUI live 行（可观测反超点）
- `task` 工具块运行期内容 = 每 agent 一行：`agent_name (desc) · 12.3s · grep src/*.rs · 1.2k tok`；完成折叠为 `Done · 45.2s · 3 tools · 8.4k tok · ok`。
- 实现载体：现有工具块（BlockHeight 缓存失效机制现成，185）；每 progress 事件 invalidate 该块。
- BlockHeight 变行数 → 视口切片已 O(视口)，长会话无 CPU 回退（185 红线守卫进测试）。

### D5 并行扇出（待定夺 1；合约 188）
- `TaskTool` 注册改 `is_concurrency_safe=true`；子循环内工具调用仍由子编排器自串行（每子独立 registry）。
- 并发闸：专用 `Semaphore(SUBAGENT_LIMIT)`，默认 4（对齐 pi MAX_CONCURRENCY=4、186 MCP 限流档），toml `agents.subagent_concurrency` 可配。
- 父批内多 task 调用进入既有并行分段（orchestrator.rs:107-141 现成机制，PARALLEL_LIMIT=8 是工具层闸，SUBAGENT_LIMIT 是子代理层闸，两层独立）。
- 结果回填仍按 `original_order`：父对话顺序确定 → 父侧 KV 前缀不受完成先后扰动。

### D6 深度守卫（稳定性，定案：默认 max_depth=2）
<!-- 2026-09-25 D9 用户定夺：默认改 1——孙代理退役为默认不可达（relay 覆写孙代身份
     为误归因面，单层委派已满足现有消费面）；深度机制与 `[agents] max_depth` 键保留
     为休眠面、显式 override 可复活。现行约定见 specs/shadow-187 depth-guard 修订；
     本节保留当时定案原文作设计史。2026-09-26 评审归真补注。 -->
- `SubagentSpec` 增 `max_depth`（**默认 2，toml 可配**）；spawn 记录携带 depth；子注册表在 `depth+1 > max_depth` 时过滤 `task` 工具。
- 对照事实（2026-09-07 用户纠正，此前报告有误）：CC 公开版即结构性深度 1——子代理工具清单不含 Agent/Task 工具，subagent 下不可能再有 subagent；codex 为显式深度报错。shadow 深度 2 = 允许一层孙代，比 CC 多一层能力，机制同 codex（结构性过滤优于报错——模型侧无错误路径）。
- 深度 2 的 token 指数风险联动：孙代结果同样受 1000-token 帽约束，且孙代事件计入父回合聚合预算面；audit 面 spawn 记录含 depth 可查树。

### D7 前缀指纹守卫（KV-cache 反超点）
- 同名 agent 的子前缀 = baseline + agent 定义 + 工具表（声明序）单源组装；`fingerprint = hash(组装产物)` 进 `SubagentStart`。
- 会话内同名 agent 指纹漂移（agent 文件热改/工具表变动）→ `cache_guard` 警告事件（不阻断）。跨 spawn 缓存命中可验证：同指纹 + 同 provider = 首回合前缀字节稳定。
- 委托内 `max_turns>1` 时子循环同一上下文续跑——子前缀缓存天然复用（现状已成立，指纹使其可验证）。

### D8 per-subagent 用量
- 子循环各回合 TurnUsage 按 subagent_id 聚合，stop 时发 `SubagentUsage { subagent_id, input, output, cache_hit, cache_miss, turns }`。
- TUI Done 行显示 tokens；audit/JSONL 均可查。CC 把 usage 塞 XML 尾块、pi 塞 details——shadow 升为头等事件。

### D9 取消传播与隔离（稳定性）
- 父回合中断 → JoinSet abort 全部子任务；子 Cancelled → `SubagentStop{ok:false}` + Failed("cancelled")（现语义保留）。
- 扇出下单子失败只折叠该子结果（错误文本进该子 Done 行），兄弟继续——JoinSet per child 天然成立，守卫测试钉住。

### D10 排除项（本轮不做，防蔓延）
- 子代理独立 JSONL 文件（归因字段化后无必要）
- 跨 spawn 的子代理 resume/pool（codex resume_agent 同型；KV 轴上子循环内续跑已复用，跨 spawn 复用留 189 评估）
- 加密 inter-agent 邮件（codex v2 形态，shadow 无此需求）
- 子代理间直接通信（v1 语义：仅经父中转）

## 四、合约草案（定夺后起草 spec 正文）

### 187 subagent 归因与可观测（观测轴+稳定性轴）
- 允许：shadow-protocol/src/event.rs（origin 字段）、shadow-core/src/subagent/**、shadow-core/src/agent/mod.rs drain 点、shadow-tui/src/render/**（live 行）、shadow-contract wire 快照 v+1、shadow-audit usage 投影
- 场景族：origin-attribution（交错流归因/旧会话兼容/守卫禁覆写）、live-forward（逐事件转发/中断收割）、usage（聚合/stop 发射）、tui-live-row（行内容/折叠/golden 不回退）、depth-guard（默认 1/工具不可见/audit 链）、fingerprint（稳定/漂移告警）
### 188 subagent 并行扇出（性能轴）
- 允许：subagent runtime 并发化、tooling TaskTool 并发标记、config 键、orchestrator 两层闸协调
- 场景族：bounded-fanout（上限/超额排队）、order-backfill（回填序=调用序）、sibling-isolation、cancel-propagation、cache-parent-unchanged（父上下文零子噪声守卫）

## 五、定夺记录（2026-09-07 用户已定）

1. **并行扇出纳入本轮**：187+188 两合约，187 先行、188 依赖其 origin 字段。用户附注：相关细节弄清楚再开发，不瞎写代码。
2. **落盘策略=摘要落盘**：JSONL 只落 SubagentStart（含 fingerprint/depth）/ SubagentStop（ok）/ SubagentUsage；子 TextDelta/ToolCall 流 TUI live-only 不入盘。
3. **守卫默认档=并发 4 × 深度 2**：允许一层孙代；用户纠正对照事实——CC 公开版 subagent 工具清单不含 Task 工具，实为结构性深度 1，设计文档已修正。
