# 主动记忆干预：shadow memory 优化设计

日期：2026-11-03
参考：`doc/reference/proactive-memory-agent.md`（arXiv 2607.08716）与
`~/project/reference/proactive-memory-agent` 源码
地位：设计文档，先于合约与代码；本文不承诺实现，只给出裁决面与分阶段路径。

---

## 0. 结论

参考论文的核心不是「更好的记忆存储」或「更好的检索」，而是
**「下一刻要不要让记忆进入控制回路」的选择性干预策略**。它把长期任务中的
失效命名为 *behavioral state decay*：任务要求、环境事实、失败尝试、诊断结论、
未完成子目标曾经被看到，却不再影响下一步决策。论文的消融说明：
维护记忆库有用，但把整库摊给行动代理（full-bank context）比选择性提醒低
2.8 个宏平均点；永远注入（always inject）在宏平均上也不如允许沉默；
没有持久记忆库、只做「顾问式提醒」（injection-only）最不稳定。

shadow 的现状与论文的差距不在存储层。`shadow-memory` 的 markdown 主题文件 +
`MEMORY.md` 索引、四类 type、抽取子代理、dream 反思、每轮预取召回都已经落地，
且明确排除向量检索。真正缺的是两点：

1. **召回决策没有轨迹上下文**：选择器只看到用户 query 和主题文件清单，
   看不到「代理刚刚在做什么、刚刚失败过什么」，因此无法回答「现在是否该提醒」，
   只能回答「哪些文件可能与 query 相关」。
2. **没有会话内的执行态台账**：跨会话记忆回答「用户/项目长期是什么样」，
   但长期任务需要的是「本次任务已经确认了什么、试过什么、还欠什么」。
   shadow 的 `TaskCreate` / `TaskUpdate` 覆盖了「未完成子目标」，
   `MEMORY.md` 覆盖了长期事实，二者之间是空的。

因此本设计不照搬「每步调用一个前沿模型」的架构，而是分三层吸收：
**L1 轨迹感知召回 → L2 会话内执行态台账 + 轮次触发干预 → L3 校准与评估**。
默认沉默，注入只走 tail append，绝不改系统提示，缓存前缀法则不动。

### 0.1 已裁决（2026-11-03）

| 裁决点 | 结论 |
| --- | --- |
| 实施范围 | 全三层（L1 + L2 + L3）一次设计，按 Phase 1→4 顺序实现 |
| 台账落点 | 会话旁路文件 `.shadow/sessions/<id>.episode.json`，原子写、随会话清扫 |
| 干预事件 | 新事件 `EventKind::MemoryInterventionInjected`，不复用召回事件 |
| 默认开关 | 全局关；`[memory] proactive_intervention = true` 显式开启 |
| 跨项目记忆 | 不纳入本次；L2 台账与会话作用域绑定（理由与候选形态见 §9） |

### 0.2 实施结果（2026-11-03 实测后收窄）

本机语料实测（40 条最大会话 / 21427 次工具调用 / 18598 次 provider 请求）
推翻了 Phase 2→4 的前提：

| 指标 | 实测 | 对本文计划的影响 |
| --- | --- | --- |
| 逐字重复失败 | 96 次 = 0.45% 轮次 | 干预层的目标场景太小，L2 收益不成立 |
| 无人值守会话（≤2 prompt）重复失败 | 0 次 | 论文的主场景在本仓语料中不存在 |
| compaction | 23 次 = 0.12% 请求 | 「状态被推出上下文」这个前提很弱，L3 触发无据 |

因此 **Phase 2 / 3 / 4 取消**（上下文的轮次触发干预、上下文压力与首轮触发、
L3 校准面均不做），Phase 1 的「轨迹感知召回」也一并搁置。实际合入的是本文
§1.1 指出的前置缺口：召回结果的注入时点原本在回合结束之后，而单条长任务只有
一个 `run_turn`，所以召回对它几乎从不生效。

已合入的形态（`core-memory-recall-timing`）：

- 召回端口 `RecallSource` 挂在主会话的 `ToolContext` 上（子代理上下文不继承）；
  调用点紧挨 `lsp_diagnostics_before_request`，每次 provider 请求组装前同步
  try-take，未就绪不等待、不占请求。
- 注入仍是 tail append 的 user 消息，前缀字节不变；回合收尾 abort 未就绪的
  选择器，不把结果留到下一回合。
- 选择器请求瘦身：去工具表（单轮作答）、`max_tokens=200`、`skip_cache_write`
  ——它的前缀与主会话在字节 0 处分叉，消息级写入永远读不回来；共享的
  static-core 段仍保留 breakpoint（选择器之间复用，是真命中）。
- 已接受边界：纯问答回合（21.2%）仍然拿不到召回，因为选择器不可能在那个
  微秒级间隔内就绪。

---

## 1. 现状取证

### 1.1 shadow 当前的记忆面

| 面 | 代码落点 | 行为 |
| --- | --- | --- |
| 存储 | `crates/shadow-memory/src/lib.rs` | 主题文件 + `MEMORY.md` 索引；四类 type；无向量；原子写；索引双帽 |
| 装配注入 | `shadow-core/src/memory/mod.rs:173` `memory_layer_with_truncation` | 会话装配时把索引渲染进系统提示 `<memory>` 层；目录头 + 素养段 |
| 每轮召回 | `memory/mod.rs:2845` `start_recall_prefetch`、`:3198` `run_recall_selector` | 用户 prompt 提交时启动选择器子查询；选择器只看到 query + 文件清单；最多 5 个文件 |
| 召回注入 | `memory/mod.rs:2919` `collect_recall_prefetch`；消费点 `cli/interactive/turn_feed.rs:486`、`cli/run.rs:5139`、`cli/rpc.rs:1082` | 回合结束后把整文件正文作为 tail `<system-reminder>` 用户消息注入；会话字节帽 60 KiB，单文件 4 KiB/200 行 |
| 回合末抽取 | `memory/mod.rs:2353` `observe`、`:2394` `extraction_arm` | 每回合末完美分叉抽取子代理；prose 门 + 直接写门；写跨会话记忆 |
| 回合末 dream | `memory/mod.rs:2513` `dream_arm` | 小时/节流/会话数三门；LLM 反思收敛 |
| 会话内任务 | `shadow-core/src/builtin/tasks.rs`；提醒在 `agent/turn.rs:3195` | `TaskCreate` / `TaskUpdate` 持久化到 `.shadow/sessions/<id>.todo.json`；跨回合提醒未完成项 |
| 压缩 | `agent/turn.rs:1260` `compact_before_round` | 每个 provider 请求前评估；单回合内可多次压缩 |
| 尾注入通道 | `agent/turn.rs:3489` `emit_tail_injection` | LSP 诊断、文件变更、任务提醒、排队 prompt、记忆召回都走同一条 tail append + 事件持久化 |

关键结构事实：**shadow 的一个 `run_turn` = 一条用户请求 + 多轮工具调用**
（`agent/turn.rs:1210` 的 loop，`:1397` 在 `tool_calls` 为空时退出）。
论文里的 "step" 更接近 shadow 的「一轮工具调用」，而不是 shadow 的 `run_turn`。
这解释了为什么现有「回合末召回、下回合生效」对单条长任务几乎无用：
单条长任务只有一个 `run_turn`，召回注入发生在它结束之后。

### 1.2 参考实现的两阶段

| 组件 | 参考实现 |
| --- | --- |
| 记忆库 | `status`（私有的进度/风险，不给行动代理看）+ `knowledge`（任务要求、环境事实、路径、API 约束）+ `procedural`（尝试与结果、失败命令、已排除假设、成功修复） |
| Phase 1 | 用工具调用改库：`memory_save_knowledge` / `memory_save_procedural` / `memory_update_status` / `memory_delete`；模型不直接重写库 |
| Phase 2 | 读更新后的库 + 最近轨迹，输出 `<context_for_action>` 提醒或 `<no_intervention/>`；默认沉默 |
| 可见上下文 | 任务描述 + 最近 8 条的滑动窗口 + 当前库；库超过 50 条时用 BM25 预筛 |
| 触发 | 第 1 步 + 之后每 N 步（主实验 N=1） |
| 注入 | Terminus2 里作为 system prompt 或 user turn 的瞬时上下文；一次性使用后清空 |

论文数据（Sonnet 4.5 / Opus 4.6 行动代理，Opus 4.6 记忆代理）：
Terminal-Bench 2.0 上 +8.3 pp / +2.4 pp；τ²-Bench 上 +6.8 pp / +2.5 pp。
消融：full-bank context 比完整系统低 2.8 宏平均点；always inject 微平均略高
0.3 点但宏平均更差；injection-only（无库）在 airline 上低于基线。

### 1.3 差距排序（按「价值 / 成本」）

| 优先级 | 差距 | 价值 | 成本 | 本设计对应 |
| --- | --- | --- | --- | --- |
| P0 | 召回选择器看不到最近轨迹 | 高 | 低（只改输入与提示） | L1 |
| P1 | 没有会话内执行态台账 | 高 | 中（新类型 + 邻接文件 + 旁路存储） | L2 |
| P2 | 单回合长任务中没有干预点 | 高 | 中高（循环内新观察者 + 触发） | L2/L3 |
| P3 | 召回注入整文件而非针对性提醒 | 中 | 中（合约改注入形状） | 暂不做，见 §4 |
| P4 | 没有干预校准指标 | 中 | 低（debug 通道 + 计数器） | L3 |
| — | 抽取提示词 / dream 质量 | 已对齐 CC，不是本次重点 | — | 不动 |

---

## 2. 可迁移与不可迁移

### 2.1 值得吸收的五条

1. **干预优先于检索**：选择器/记忆代理的产物不是「相关文件列表」，
   而是「现在要不要让某条已有的执行态进入下一步」。
2. **两阶段分离**：先维护紧凑台账，再单独决定是否提示。
   维护与提示分开，避免「每次更新都必须说点什么」。
3. **沉默是显式动作**：`<no_intervention/>` 与提醒同等重要；
   默认沉默，只在「记住的状态很可能改变下一步」时说话。
4. **滑动窗口 + 任务描述**：记忆代理不需要看全量轨迹；
   任务描述提供锚点，最近 K 步提供当前行为，台账提供窗口之外的状态。
5. **procedural 是失败循环的解药**：记录「试过什么、为什么失败、什么已排除」，
   比记录「事实」更能防止重复踩坑。

### 2.2 不能照搬的五条（shadow 硬约束）

| 参考做法 | 为什么不能直接搬 | shadow 的替代 |
| --- | --- | --- |
| 每步调用一个前沿记忆模型 | 交互场景延迟与成本不可接受；硬件红线要求单主 agent 无子代理工作时单核 ≤4%、内存 ≤60 MB | 只在确定性触发点启动 side-query；同一 provider；可配间隔与上限；默认关闭 |
| 把提醒写进 system prompt | 缓存前缀稳定是第一法则；中途改系统提示会让稳态命中率跌破 99% | 只走 tail append 的 `<system-reminder>` 用户消息；`emit_tail_injection` 通道 |
| BM25 / 向量预筛 | PRD 明确排除向量/embedding/语义检索；bm25 虽非向量，但 shadow 的既定设计是「grep + LLM 侧选择」 | 台账容量做硬帽（条目数/字节数）；超帽按确定性规则淘汰，不做检索 |
| 私有 `status` 字段再建一套 | shadow 已有 `TaskCreate` / `TaskUpdate` 的任务台账和跨回合提醒，重复建设会制造第二份真相 | 台账的 `status` 只给记忆 pass 自己看，永不注入；未完成子目标直接读现有 task 快照 |
| 把 procedural 写进跨会话持久记忆 | 修复配方/调试过程会迅速过期；现有抽取提示词明确「不要保存 debugging solutions or fix recipes」 | procedural 只做会话内台账，随会话生命周期删除；跨会话仍由抽取/dream 负责 |

---

## 3. 设计总览

### 3.1 三层

```
L1 轨迹感知召回（prompt 提交时，零新增调用）
    用户 query + 最近轨迹摘要 + 主题清单 → 选择器 → 整文件 tail 注入（沿用现有形状）

L2 会话内执行态台账 + 轮次触发干预（核心）
    工具轮边界 → 确定性触发 → 两阶段 side-query
      Phase 1: 更新台账（JSON ops）
      Phase 2: 提醒 / 沉默（XML）
    → 下个 provider 请求前 tail 注入一条短提醒

L3 校准与评估
    每次 pass 的注入/沉默/引用计数 → debug memory 通道 + /status
    离线 fixture 语料 + 人工评估；不在 CI 里断言模型质量
```

L1 与 L2 相互独立，可以分开落地。L1 不改变任何注入形状，只让选择器多看到
最近轨迹；L2 才引入台账与新事件。

### 3.2 数据流（L2）

```
                    ┌──────────────────────────────┐
                    │ 主 AgentLoop                  │
                    │  run_turn: provider ↔ tools   │
                    └──────┬───────────────┬───────┘
       after tool round    │               │  before every provider request
                           ▼               ▼
                 note_tool_round()     drain_intervention_block()
                           │               │
                           ▼               │
                 InterventionSource        │
                 ├─ 触发判定（确定性）      │
                 ├─ spawn 两阶段 pass ──┐   │
                 │                      │   │
                 │   ┌──────────────────▼───▼────────────┐
                 │   │ Phase 1: window + bank + tasks →  │
                 │   │          JSON ops → 原子写台账     │
                 │   │ Phase 2: 更新后 bank → XML 决策    │
                 │   └──────────────────┬───────────────┘
                 │                      │ reminder / silence
                 │                      ▼
                 │               pending slot
                 └──────────────────────┘
```

`InterventionSource` 是挂在 `ToolContext` 观察者槽上的一个 trait 对象，
与现有 `LspDiagnosticsSource` 同构：主循环在每个 provider 请求前调用
`drain_intervention_block()`，在每轮工具执行后调用 `note_tool_round()`。
子代理上下文不携带该观察者，所以「仅主会话」是结构性保证，不靠运行时判断。

### 3.3 会话内执行态台账

**形态**：一个会话级 JSON 旁路文件，不是 `MEMORY.md` 主题，不进索引，
不参与跨会话召回。与现有 `.shadow/sessions/<id>.todo.json`、
`<id>.facts.json` 同级。

**路径**：`<project>/.shadow/sessions/<session_id>.episode.json`。
由 `shadow-rollout` 提供文件名单源，并加入会话清扫的旁路清单
（`store.rs` 的 sidecar 清理臂）。会话过期时与 todo/facts 一起被清掉。

**结构（设计草图，不是最终 wire schema）**：

```text
EpisodeBank {
    version: u32,
    status: String,              // 私有，永不注入
    knowledge: Vec<Entry>,       // 任务要求、环境事实、路径、版本、API 约束
    procedural: Vec<Entry>,      // 尝试/结果、失败命令、已排除假设、成功修复
    last_pass_round: u64,
    last_injected_round: Option<u64>,
    last_injected_fingerprint: Option<String>,
}

Entry { id: String, content: String, created_at: String }
```

**容量硬帽**（常量，先不做配置）：
单条 512 字节、knowledge 64 条、procedural 64 条、status 2 KiB、
整文件 16 KiB。超帽按「最旧优先」淘汰，并在 debug memory 通道记一行。
不做检索、不做摘要、不做向量。

**生命周期**：
- 会话装配时读取；缺失或损坏视为空库（旁路文件不是真相，坏了不影响会话）。
- 每次 pass 原子写回（沿用 `atomic_write` 纪律）。
- `/clear` 重置；会话 fork 保留前缀时复制，新会话 id 独立。
- 会话清扫删除。
- 信任门：未受信项目不安装 `InterventionSource`，零读取、零注入、零写。
- 极简模式（contract 207）：不安装。

**隐私**：台账内容来自模型对工具输出的归纳，与工具输出同属会话数据；
旁路文件落在 `.shadow/sessions/`（0700），随会话清扫。它不写进
`.shadow/memory/`，不进入跨会话索引。

### 3.4 两阶段 pass

**输入（全部有帽）**：
1. 任务描述：当前 `run_turn` 的用户 prompt；长会话再附最近一次压缩摘要
   （若有），各截断到 2 KiB。
2. 最近轨迹摘要：最近 K 轮工具调用的结构化摘要（工具名、参数截断、
   结果首尾、错误标志、代理分析/计划文本），总帽 8 KiB。
   这与参考实现的 `_format_step_entry` 同形，不直接塞原始 JSONL。
3. 台账：status + knowledge + procedural，总帽 16 KiB。
4. 现有任务快照：`TaskStore::load` 的未完成项（只读，不修改）。
5. 可选：跨会话记忆索引的**摘要行**（name + description），
   默认不塞整索引；只在需要引用长期事实时由 pass 明确要求。
   第一版可以完全不塞，避免与 L1 召回重复。

**Phase 1（更新台账）**：一条用户消息，要求只输出一个 JSON 对象：

```json
{
  "status": "……",
  "save_knowledge": ["……"],
  "save_procedural": ["……"],
  "delete": ["k3", "p1"]
}
```

Rust 侧负责：解析、校验、分配 id、去重、容量淘汰、原子写回。
模型不直接改文件，也不拥有 id 分配权。空对象、解析失败、超时都视为
「本次不更新」，pass 继续进入 Phase 2（参考实现的 Phase 1 失败不阻断 Phase 2）。

用 JSON 而不是工具调用：没有工具面、没有沙箱面、一轮完成、确定性解析。
参考实现用工具调用是为了 SFT/RL 接口；shadow 不需要那个训练面。

**Phase 2（决定是否干预）**：同一子会话的第二条用户消息，
附上 Rust 应用后的台账（含 id）和同一份轨迹摘要，要求二选一：

```text
<context_for_action>
……（不超过 1200 字符 / 约 300 token 的观察式提醒）
</context_for_action>
```

或

```text
<no_intervention/>
```

**接地约束（比参考实现更硬的一条）**：
提醒必须至少引用一个真实存在的台账 id（例如 `[k2]`、`[p1]`），
或一个现有任务 id（`[task:<id>]`）。解析时逐条核对：
引用不存在、零引用、只有泛泛建议 → 一律判为沉默。
这条把论文的 "memory-grounded" 从提示词口号变成可机械检查的不变量，
也直接压制论文自己承认的失败模式（推测性推断、重复已知信息、无必要提醒）。

**提示词资产**：`shadow-core/src/prompt/assets/memory-intervention.md`
（`include_str!` 单源）；按仓库惯例，合约侧保留一份字节相同的副本并有
等价性守卫。提示词只写在资产里，不在 Rust 里拼长文本。

**失败姿态**：任何错误（超时、解析失败、provider 错误、引用不合法）
都归为沉默；pass 不抛出、不阻断回合、不写坏台账。

### 3.5 注入面

- **只走 tail append**：`AgentLoop::emit_tail_injection`，与 LSP 诊断/
  文件变更/任务提醒同一条通道。消息形如：

```text
<system-reminder>
memory intervention（session execution state; verify against the current
observation before acting）:
……提醒正文……
</system-reminder>
```

- **绝不改系统提示、绝不插入历史中段**。前缀稳定，稳态缓存命中率不受影响；
  注入本身是新的 tail 字节，下一次请求只多出这一条。
- **清洗**：提醒正文经 `sanitize_memory_text`（与召回正文同一注入卫生面）。
- **去重与冷却**：同一指纹（归一化后的提醒文本）在一个会话内只注入一次；
  两次注入之间至少隔 K 轮（建议 K=3）；每回合最多注入 M 条（建议 M=4）；
  台账为空或引用不合法时直接沉默。
- **事件**：新增 `EventKind::MemoryInterventionInjected { cited, content }`。
  `cited` 是提醒引用的台账/任务 id（注入体里出现的 `[k2]` / `[task:<id>]`，
  去重保序），`content` 是完整 `<system-reminder>` 正文。
  wire 面的完整清单（少一处就会静默丢行或渲染成空白）：

  | 面 | 改动 |
  | --- | --- |
  | `shadow-protocol/src/event.rs` `EventKind` | 新变体 + 文档注释（写入时机、语义、审计说明） |
  | `type_name()` | `"memory_intervention_injected"` |
  | `min_session_version()` | 35（当前 `CURRENT_SESSION_VERSION = 34`） |
  | `is_audit_event()` | 纳入：模型实际收到的注入内容必须可追溯 |
  | `injected_reminder_text()` | 纳入：resume 重建消息与 mid-turn 投影共用的单一访问器 |
  | `persists_mid_turn()` | 主循环注入的 `origin` 为 `None`，现行谓词已覆盖，无需改 |
  | `shadow-protocol/src/lib.rs` | `CURRENT_SESSION_VERSION` 34 → 35 |
  | `shadow-contract` | 迁移 step 注册（034 冻结纪律：bump 必配对） |
  | `shadow-audit` | 一行摘要：`memory_intervention_injected: <cited 列表>`；正文不进审计 |
  | `shadow-tui` | 时间线一行 notice（引用 id 列表），正文折叠 |
  | `shadow-cli` | 四个消费/装配面：`run` / `interactive` / `serve` / `rpc` |

  新增变体会命中现有的穷举守卫（`test_min_session_version_exhaustive_arms`、
  `type_name` 与 `is_audit_event` 的完备性检查），这是预期的编译期/测试期拦截，
  不是障碍。
- **顺序**：在请求头，记忆干预排在 LSP/文件变更/任务提醒之后、
  排队用户 prompt 之前——操作者的原文始终是最后一条。

### 3.6 触发策略

不学「每步无条件跑」，用确定性信号决定是否启动一次 pass：

| 触发 | 默认 | 说明 |
| --- | --- | --- |
| 每 N 轮工具调用 | N=8，可配 | 长任务的兜底节奏 |
| 上一轮工具出错 | 开 | 失败循环的高价值时刻 |
| 同一工具+参数连续失败 ≥2 次 | 开 | 比单纯出错更强的信号 |
| 上下文用量越过阈值（如 80%） | 开 | 压缩前把执行态写进台账 |
| 首轮工具执行后 | 开一次 | 捕获任务要求，但不在纯问答时启动 |
| 回合结束 | 不触发 | 下一回合的召回由 L1 负责 |

**并发与预算**：
- 同一时刻只允许一个 pass 在飞；在飞时新的触发直接跳过（不排队、不补跑）。
- pass 有超时（建议 30 s）与总调用上限（每回合 8 次、每会话 200 次），
  超限后本次会话沉默。
- pass 是 spawned side-query，不阻塞回合；结果在后续请求头被 drain。
  回合结束时若结果未就绪，提醒丢弃，但台账更新仍然保留给下一回合。

### 3.7 与现有系统的分工

| 系统 | 负责 | 与本设计的关系 |
| --- | --- | --- |
| `TaskCreate` / `TaskUpdate` | 未完成子目标、操作者可见的进度 | 台账只读任务快照，不重复维护；不改任务提醒 |
| 压缩 | 单回合内上下文裁剪 | 台账是压缩后的「执行态备份」；压缩压力是触发信号 |
| 抽取子代理 | 跨会话长期事实/偏好 | pass 永不写跨会话记忆；两者不共享文件 |
| dream | 跨会话记忆收敛 | 与台账无关；不读台账 |
| L1 召回 | 跨会话主题文件 | 与 L2 独立；可同时注入，各自去重 |
| Lua/hook | 生命周期钩子 | 台账是 harness 内部簿记，不提供 hook 面（与 dream/召回同侧） |

### 3.8 校准面（L3）

L3 不改变行为，只把「干预是否被恰当使用」变成可观测的量。三块：

**其一，debug 计数器。** 全部走现有 `DebugChannel::Memory`，每行以
`intervention:` 前缀，字段固定：

| 字段 | 含义 |
| --- | --- |
| `trigger` | 触发原因：`interval` / `tool_error` / `repeat_failure` / `context_pressure` / `first_round` / `forced` |
| `round` | 触发时的工具轮序号 |
| `phase1` | `ops=<n> applied=<n> rejected=<n>`（解析失败与非法 op 分别计数） |
| `phase2` | `inject` 或 `silence` |
| `silence_reason` | 沉默原因：`model_noop` / `no_citation` / `bad_citation` / `duplicate` / `cooldown` / `over_budget` / `timeout` / `error` |
| `cited` | 引用 id 列表 |
| `elapsed_ms` | 两阶段总耗时 |
| `dropped_unready` | 回合结束时结果未就绪被丢弃（0/1） |

**其二，会话级汇总。** `/status` 增加一段（仅在开关开启时显示）：
`memory intervention: on (passes 12, injected 3, silent 9, truncated 0)`。
不新增事件，不落盘；纯粹是当前进程的读数。

**其三，离线 fixture 语料。** 目的不是断言模型质量，而是锁住「机械判定」，
并为人工评分提供固定输入。五个语料，每个都是「脚本化的两阶段回复 + 期望判定」：

| 语料 | 输入 | 期望 |
| --- | --- | --- |
| `requirement-violation` | 台账有要求条目，最近轨迹正准备违反 | 注入，且 `cited` 含该条目 id |
| `repeat-failure` | procedural 记了失败命令，最近轨迹重复同一命令 | 注入 |
| `already-visible` | 提醒内容在最近轨迹里原样出现 | 沉默（模型若仍注入，接地/去重判定并不拦截，但在人工评分里记为校准错误——这一条明确只做人工评分，不做机械断言） |
| `no-memory` | 台账为空 | 沉默 |
| `speculative` | 台账无相关条目，模型给出泛泛建议 | 沉默（零引用即沉默，机械可判定） |

CI 只判定可以机械判定的四类：`no-memory`、`speculative`、`requirement-violation`
与 `repeat-failure` 的注入、以及 `already-visible` 的「若注入则必须引用真实 id」。
「该不该说」的质量判断留人工，写进 `progress.md` 而不是测试断言。

---

## 4. 不建议做的事

1. **不要把召回注入从「整文件」改成「只给提醒」作为第一步**。
   现有合约（160）承诺整文件正文 + 截断指针；改成合成提醒会丢掉可核对细节，
   也会让「模型自己 read 文件」成为新的失败点。L1 先只改选择器的输入，
   注入形状不动；等 L2 的接地约束被证明有效，再讨论是否给 L2 注入加
   「文件指针」而不是正文。
2. **不要把 procedural 变成第五种跨会话 type**。
   PRD 的四类 type 是跨会话语义；procedural 是会话内执行态。
   混在一起会让 `MEMORY.md` 迅速被过期的调试过程污染。
3. **不要引入 BM25/向量索引**。台账有硬帽，整库进提示词足够；
   超过硬帽就淘汰，不做检索。这是 PRD 的硬红线，不是欠账。
4. **不要在每轮无条件调用记忆模型**。触发必须稀疏、可配、可关；
   默认关闭，长任务/`run` 面显式开启。
5. **不要给 `status` 做模型可见面**。它只给 pass 自己看；
   模型可见的未完成项来自现有 task 提醒，避免第二份进度真相。

---

## 5. 代码与合约落点

### 5.1 core

| 落点 | 内容 |
| --- | --- |
| `shadow-core/src/memory/intervention.rs`（新） | `EpisodeBank`、两阶段 pass、触发状态、解析/校验/接地、注入去重 |
| `shadow-core/src/toolkit/mod.rs` 观察者槽 | `Option<Arc<dyn MemoryInterventionSource>>`；`with_memory_intervention`；子上下文不复制 |
| `shadow-core/src/agent/turn.rs` | 请求头 drain（挨着 `lsp_diagnostics_before_request`）；工具轮后 `note_tool_round`；新增 `memory_intervention_before_request` |
| `shadow-core/src/agent/events.rs` | `injected_reminder_text` 纳入新事件；resume 重建走同一访问器 |
| `shadow-core/src/prompt/assets/memory-intervention.md`（新） | 两阶段提示词资产 |
| `shadow-core/src/memory/mod.rs` | L1：选择器请求增加轨迹摘要；`run_recall_selector` 的输入扩展 |

### 5.2 其他 crate

| crate | 内容 |
| --- | --- |
| `shadow-rollout` | `<id>.episode.json` 文件名单源 + `reap_session_artifacts` 旁路清单 |
| `shadow-config` | `[memory] proactive_intervention`（bool，默认 false）、`proactive_interval_rounds`（严格正整数，默认 8）、`proactive_max_passes_per_turn`（默认 8）、`proactive_max_passes_per_session`（默认 200）；未知键清单同步 |
| `shadow-protocol` | 新变体 + `type_name` + `min_session_version` 35 + `is_audit_event` + `injected_reminder_text`；`CURRENT_SESSION_VERSION` 34→35 |
| `shadow-contract` | 版本 bump 配对的迁移 step |
| `shadow-cli` | run / interactive / serve / rpc 四个装配点安装 source；信任门/极简门沿用现有闸 |
| `shadow-tui` / `shadow-audit` | 时间线一行 notice（引用 id）；审计摘要（正文不进审计） |
| `shadow-debug` | `DebugChannel::Memory` 记录触发原因、注入/沉默、沉默原因、引用 id、耗时 |

配置四键的理由：两个上限不能写成常量，因为 provider 成本随模型变化；
但都必须严格正整数（沿用 `resolve_memory_settings` 的 `read_strictly_positive` 面），
且都写进 `MEMORY_SETTING_KEYS`，否则拼错的键会静默无效。

### 5.3 合约

按仓库「合约先于代码」的七步法：

1. 新需求 `knowledge/requirements/req-shadow-<NNN>-proactive-memory.md`（EARS），
   至少覆盖：会话内台账、两阶段更新、选择性注入、沉默默认、缓存前缀不破、
   信任门、会话清扫。
2. 在 `specs/generated/shadow-core.spec.md` 追加 Rule + 场景；
   L1 的召回输入变化归 `shadow-core` 的记忆面。
   `specs/generated/shadow-memory.spec.md` 只在 store 行为变化时动；
   本设计默认不动 store。
3. 异常场景不少于正常场景：provider 失败、JSON 非法、引用不存在的 id、
   超时、并发在飞、台账损坏、未受信项目、/clear、resume、压缩后窗口。
4. 每条 `那么` 必须能被一个具名测试判定；模型质量不进 CI，
   机械行为（触发/解析/接地/注入/持久化）必须可判定。

### 5.4 建议的 Rule 与场景骨架

`specs/generated/shadow-core.spec.md` 追加四组 Rule（名称示意，实施时按
文件现有命名风格调整）：

| Rule | 场景要点 | 见证测试方向 |
| --- | --- | --- |
| `proactive-intervention-gate` | 开关关闭 / 未受信 / 极简 / 子代理上下文 → source 不安装，零读取零注入 | scripted provider 断言零请求、零读取 |
| `episode-bank-lifecycle` | 原子写、容量淘汰、损坏视为空、`/clear` 重置、fork 复制、清扫删除 | 临时目录 + 直接读文件断言 |
| `intervention-grounding` | 零引用 / 假引用 / 空块 / 超长 → 沉默；合法引用 → 一条注入 + 事件 | 两阶段 scripted 回复 |
| `intervention-cache-prefix` | 注入只追加 tail；系统提示与既有消息字节不变 | 逐轮捕获请求字节，前缀相等 |

`specs/generated/shadow-protocol.spec.md` 追加新事件的 wire 面场景：
`type_name` / `min_session_version = 35` / 审计纳入 / `injected_reminder_text` /
低版本会话文件省略该行。

`specs/generated/shadow-config.spec.md` 追加四键的解析与未知键告警场景。

`specs/generated/shadow-rollout.spec.md` 追加旁路文件清扫场景。

L1 不新增 Rule，只在 160 的召回归属场景里补一个「选择器输入含轨迹摘要」的
假设分支——注入形状不变，属于行为扩展而非新机制。

---

## 6. 分阶段实施与验收

### Phase 1 — 轨迹感知召回（L1）

- 改动：`run_recall_selector` / `recall_selection_request` 增加「最近轨迹摘要」
  输入；选择器提示词增加一段「用最近行为判断哪些长期事实会改变下一步」；
  输出格式与注入形状完全不变。
- 不新增：存储、事件、配置键、调用次数。
- 验收：
  - 提示词组装含摘要，空轨迹时退化为原形状；
  - 选择器仍只解析合法 stem，返回空仍是合法结果；
  - 现有 160 场景全绿；lifecycle 0 fail 0 skip。
- 风险：摘要占 token；用 8 KiB 硬帽与「只取最近 2 个回合」控制。

### Phase 2 — 执行态台账 + 轮次触发干预（L2 核心）

- 改动：`EpisodeBank` + 旁路文件 + 两阶段 side-query + 观察者槽 +
  请求头 drain + 工具轮后触发 + 新事件 `MemoryInterventionInjected` +
  配置四键；协议版本 34→35。
- 触发先只开三个：每 N 轮、工具出错、重复失败；上下文阈值与首轮
  作为 Phase 3 补。
- 验收（scripted provider，全部确定性）：
  - 台账读写/原子写/容量淘汰/损坏回落；
  - Phase 1 非法 JSON → 不更新且继续 Phase 2；
  - Phase 2 零引用/假引用/空块 → 沉默；
  - 合法引用 → 恰好一条 tail 注入，事件可 resume 重建；
  - 同一指纹第二次 → 沉默；在飞第二次触发 → 跳过；
  - 未受信项目/极简模式/开关关闭 → source 不安装，零读取；
  - `/clear` 重置，会话清扫删除旁路文件，fork 的复制规则；
  - 旧版本会话文件（v34 头）写入新事件时该行被省略而不写坏。
- 性能验收：主循环每轮只多一次同步槽检查与一次摘要克隆；
  pass 在飞不阻塞 provider 请求；无 pass 时零 token 新增。

### Phase 3 — 上下文压力与首轮触发（L2 补全）

- 改动：`note_tool_round` 的 `RoundStats` 增加 `context_ratio`（读
  `projected_used_tokens()` 与 `budget` 的 effective window，不新增采样）；
  越过阈值触发一次；首个工具批次后触发一次。
- 验收：压缩前台账已捕获最近要求；压缩后提醒可被 drain；
  压缩本身的行为不变（现有 compaction 合约全绿）。

### Phase 4 — 校准与评估（L3）

- 改动：§3.8 的 debug 计数器 + `/status` 汇总段 + 五个 fixture 语料。
- 验收：可机械判定的四类场景全绿；`already-visible` 只做人工评分记录；
  模型决策质量不进 CI。若后续能在真实长任务上跑对照，再谈收益数字。

**实施顺序**：Phase 1 先合入（低风险、可独立回退）；Phase 2 是核心，
按合约七步走；Phase 3 依赖 Phase 2 的 `RoundStats`；Phase 4 最后，
因为它只为前三层提供可观测性。

---

## 7. 风险与未决

| 风险 | 表现 | 缓解 |
| --- | --- | --- |
| 提醒噪声 | 模型重复已知信息、过早推断 | 默认沉默；接地引用；长度帽；去重；冷却；debug 可见 |
| 成本 | 每个 pass 两次模型调用 | 稀疏触发；同一 provider 的 side-query；每回合/每会话硬上限；默认关闭 |
| 延迟 | pass 与主循环争用 provider | spawned、非阻塞；在飞跳过；结果过期丢弃 |
| 缓存 | 注入位置不当会破坏前缀 | 只走 tail append；不碰系统提示；注入在请求头 |
| 台账过期 | 长会话中旧结论误导 | 每次 pass 可 delete；会话级生命周期；压缩前触发更新 |
| resume / fork | 台账与消息不同步 | 台账是旁路缓存，坏了视为空；注入消息由事件重建；fork 复制/重置规则在合约里钉死 |
| 信任/隐私 | 未受信项目读记忆 | source 与 recaller 同门安装；未受信零安装 |
| 测试不可判定 | 模型质量无法进 CI | 机械行为全可判定；质量靠离线 fixture + 人工评估 |

**已裁决（2026-11-03）**：

1. 新事件 `MemoryInterventionInjected`。（不复用召回事件：审计与 TUI 必须能
   区分「跨会话记忆召回」与「会话内执行态干预」，两者的合同语义不同。）
2. 台账放会话旁路文件 `.shadow/sessions/<id>.episode.json`。（它只是缓存，
   坏了视为空，不值得为它增加 resume 重建路径。从事件日志派生会更「单一真相」，
   但每次 pass 都要重放整段会话，且与压缩后的窗口定义纠缠。）
3. 默认全局关，`[memory] proactive_intervention = true` 显式开启。
   （默认关符合「零成本、可预期」；headless 默认开会让成本在操作者不知情时增长。）
4. 不引入 `proactive_model`，第一版强制使用会话同一 provider。
   （独立模型会引入第二套凭据、能力与缓存路径；等有证据表明同一模型效果不足
   再单独立约。）

**仍然未决（不阻塞 Phase 1）**：

- 注入冷却轮次与「每回合最多注入条数」的具体默认值：设计给 K=3 / M=4，
  需要真实长任务数据校准；先以常量落地，配置键留待有数据后再加。
- `already-visible` 这类「该沉默但模型说了」的情况是否要在提示词里加
  硬性去重检查（把最近 2 轮的可见文本做子串比对，命中就沉默）。
  这一步能机械可判定，但会引入「语义等价但字面不同」的漏判；先用人工评分
  观察频率，再决定是否加。

---

## 8. 与参考实现的对应表

| 参考实现 | shadow 设计 |
| --- | --- |
| `UniversalMemory` status/knowledge/procedural | `EpisodeBank`（会话级旁路文件）；status 私有 |
| `BANK_TOOLS` 四个工具 | Phase 1 的 JSON ops（无工具面） |
| Phase 1 工具调用改库 | Rust 校验/分配 id/原子写 |
| Phase 2 `<context_for_action>` / `<no_intervention/>` | 同形 XML；额外要求引用台账 id |
| 滑动窗口 8 步 | 最近 K 轮结构化摘要，8 KiB 帽 |
| 每 N 步触发 | 确定性触发：每 N 轮 + 出错 + 重复失败 + 上下文压力 |
| system prompt 注入 | tail `<system-reminder>`；缓存前缀法则 |
| BM25 预筛 | 不引入；硬帽 + 淘汰 |
| 一次性清空注入 | 去重 + 冷却；消息留在历史（append-only） |

---

## 9. 跨项目记忆（本次不做）

裁决：**不纳入本次实现**。L2 台账与会话作用域绑定，跨会话记忆继续随项目走
（`MemoryStore::open(project_root)` 只接受项目根，路径固定 `<project>/.shadow/memory/`，
这是 2026-09-01 的既定决定，PRD §8.5 与它一致）。本机 `~/.shadow/memory/` 是空目录，
不是特性。

### 9.1 为什么不该让 L2 跨项目

参考实现的记忆库是 **episode 级**的：每个 task 新建 agent 与 `UniversalMemory`，
容器结束即丢弃；`reset_status_on_episode = true`。它跨任务迁移的是**被训练的干预策略**
（SFT + GRPO），不是记忆库本身。

也就是说，论文恰好支持这个判断：**干预能力可跨任务复用，执行态不能**。
把上一个任务的 procedural（失败命令、已排除假设、修复配方）带进新项目，
正是论文要治的噪声——无关旧结论冒充当前上下文。

### 9.2 为什么整库也不该跨项目

- 项目级记忆的主体是仓库历史决策、未修缺陷、评审结论；跨项目混合会互相污染。
- `MEMORY.md` 的 200 行 / 25 KiB 预算会被别的项目吃掉。
- 信任边界：未受信项目现在零读取。项目无关的全局层会形成
  「A 项目由模型写入 → B 项目未受信会话读进模型上下文」的跨项目注入链。

### 9.3 真正跨项目的只有一类内容

四类 type 中只有 `user` 本质项目无关；`feedback` 部分是（语言、语气），
部分不是（本仓库的 lint 纪律）；`project` / `reference` 基本绑项目。

因此若将来要做，安全形态只能是下面这一种，且应当**独立立约**（不与 L2 绑定）：

- 单个文件 `~/.shadow/memory/global.md`，无索引，硬帽几 KiB。
- 只承载 `user` 与真正跨项目的 `feedback`。
- **会话侧只读**：抽取子代理与 dream 的写门继续只指向项目 store；
  写入只能由操作者手工编辑或显式 `/remember --global`。
- 装配时并入 `<memory>` 层，单独标题标注来源，不占项目索引预算。
- 默认关闭，`[memory] global_layer = true` 才读；不参与召回候选集。

### 9.4 何时再议

出现下面任一证据时再立约：操作者在多个项目里反复手工重复同一条偏好；
或真实长任务数据显示「跨项目事实缺失」是主要失败原因。仅凭「论文提到记忆」
不构成证据——论文做的是 episode 内干预。
| 前沿模型记忆代理 | 同一 session provider 的 side-query；默认关闭 |
