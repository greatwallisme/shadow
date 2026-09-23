# 审核报告：shadow-core / context 面（`src/context/`）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态逐行审查（`context/mod.rs` 全部生产代码 424 行 + 内联测试 256 行）＋ 合约比对（005/039/044/052/064/104/112/144/190/020 等）＋ 跨 crate 装配/消费点核对（`agent`·`compaction`·`prompt`·`diagnostics`·CLI·SDK·memory·subagent）＋ 定点实证（`/tmp/ctxprobe` 外部探针经 path 依赖调用 `shadow-core` 公开 API 复现，跑完即删；仓库内未写入任何代码）＋ 模块测试实跑 |
| 审核范围 | `crates/shadow-core/src/context/`：`mod.rs`（生产 1–424，测试 425–680）。跨 crate 只核对调用点：`agent/mod.rs`（构造/with_context_window/toolset_changed_rebuild/set_latch/set_effort）、`agent/turn.rs`（prune/build_request/schema_bytes/prefix_fingerprint）、`agent/events.rs`、`agent/compaction.rs`（sent/unsent 切分与 mark_prefix_sent）、`compaction/mod.rs`、`diagnostics/mod.rs`、`shadow-cli`（run/interactive/invariant_guards）、`shadow-sdk/harness.rs`、`shadow-config` |
| 参照合约 | 005（本面主合约）+ 039/044/064/068/104/112/144/190/020/051/062/200 |
| 需求追溯 | REQ-SHADOW-006 / REQ-SHADOW-008；PRD §7.1（缓存前缀第一法则）、§7.1.5（门闩纪律） |
| 未做 | 未跑全量 `cargo test`/`clippy`/`agent-spec lifecycle`；未审 `agent`·`compaction`·`diagnostics` 本体（只核对其与 context 面的接口与数据来源）；CTX-1 未构筑端到端（hook 拒绝 + 整轮超时）复现，只做了公开 API 层的形态实证 + 触发链代码交叉 |

**严重度定义**：P1 = 合约违反 / 崩溃 / 持久化数据错误，且已在生产装配路径上可达；P2 = 明确缺陷（行为错误或安全面缺口），有实证或强代码依据；P3 = 健壮性 / 合约-实现漂移 / 边界待定夺；P4 = 卫生问题。

## 结论

本面是"前缀稳定第一法则"的落点，**主干纪律是正确的**：`system_prompt` 首写冻结（二次调用 no-op）、`current_date` 构造期钉死、schema 按字节比对缓存、门闩表进指纹且 `lock`/`override` 两形态共享同一 `values_hash` 节、`MessageStore` 用 `sent_count` 把"已发送前缀"与"未发送尾巴"分开且**没有任何旁路能改动已发送 assistant 消息**（全仓 `\.content = `／`get_mut` 生产写入点为零，唯一入口是 `try_mutate`）。压缩/交替修复/崩溃恢复三条重建路径都经 `mark_prefix_sent` 在 fresh store 上恢复边界，104 的"未发送消息永不折叠进摘要"有结构性保证。

问题集中在一处**行为缺陷**与三处**合约-实现漂移**：

1. `prune_orphaned_tool_calls` 只覆盖"零结果"孤儿，**"部分回填"形态会把 store 弄成 wire 非法**（留下没有 assistant 承载的 `tool` 消息）——而 064 在 resume 路径对同一形态用的是"只保留已解析调用"的另一套语义，两条路径对同一事件形状分叉（CTX-1，P2）。
2. 模块头与 `Latch::reset` 的文档仍写"门闩 `/clear` **或 `/compact`** 重置"，与合约 190／`reset_latches` 自身的文档**完全相反**——190 Phase 3 修复轮的评审原文正是"注释与决策句同步修正防维护者按注释把正确代码改错"，本面残留了那处未同步的注释（CTX-2，P3）。
3. 005 的 **critical 场景**（"跨轮前缀字节一致"）绑定在 `ContextManager::wire_prefix` 上，而该函数**生产零调用**（`invariant_guards.rs:193` 已把它登记为调试访问器），它拼出的"前缀"也不是任何真实请求的字节（CTX-3，P3）。
4. `ContextBudget` 在解析窗口 ≤ 33k 时静默给出 `autocompact_threshold = 0`，即**每轮都触发自动压缩**；`context_window = 32768` 是合法配置（144 只拒 0/负/非整数），这条边界无人守（CTX-4，P3）。

其余为卫生项（CTX-5 ~ CTX-9）。本面**没有发现缓存前缀稳定性类缺陷**：`Latch` 的表序确定、`values_hash` 用 BTreeMap 序、日期/系统提示/schema 三节在会话内均冻结，与 005/190 的字节纪律一致。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CTX-1 | **P2** | `prune_orphaned_tool_calls` 的"部分回填"形态（hook 拒绝已回填、批量被整轮超时丢掉）删掉/清空公告却**保留已回填的 `tool` 消息** → 续轮请求含"无 assistant tool_calls 承载的 tool 消息"（provider 400，store 不自愈）；resume 路径对同一事件形状（064）保留已解析调用、产出 well-formed，两条路径语义分叉。实测两形态均留下孤儿 tool 消息 | `context/mod.rs:213-259`；`agent/turn.rs:1152`、`:1351`、`:237`；`shadow-cli/src/run.rs:715`；`specs/shadow-064` |
| CTX-2 | P3 | 门闩重置范围文档与合约 190 相反：模块头 `:5` 与 `Latch::reset` 文档 `:106` 仍写"`/clear` 或 `/compact`"，而 `reset_latches` 文档 `:393-399` 与 190 的决策是"仅 `/clear`，`/compact` 刻意保留"（`agent/compaction.rs:216` 的 `end_session_compact(true)` 只在 clear 路径重置）；`doc/prd.md:153` 同源残留 | `context/mod.rs:5`、`:106`；`agent/compaction.rs:216`；`specs/shadow-190` |
| CTX-3 | P3 | 005 的 critical 场景"跨轮前缀字节一致"及场景"工具集变更触发前缀重建"只绑定在 `ContextManager::wire_prefix`（生产零调用；`invariant_guards.rs:193` 登记为调试访问器）；该函数拼的 `prompt ++ rfc3339(now) ++ schema`（无分隔符）不是任何真实请求字节，`current_date` 根本不进 wire——critical 场景的证据面是死路径 | `context/mod.rs:359-370`、`:439`、`:464`；`agent/turn.rs:2214-2225`；`shadow-cli/tests/invariant_guards.rs:192-196` |
| CTX-4 | P3 | 预算在小窗口静默退化：`effective = window - min(20k, window)`、`threshold = effective - 13k`，**window ≤ 33_000 时 threshold = 0**（实测 32_768 → `over_threshold(0) = true`）→ `should_compact` 恒真、每轮跑一次压缩；`context_window` 只校验"正整数"，32k 级模型是常见合法配置 | `context/mod.rs:39-48`、`:52-54`；`compaction/mod.rs:419-421`；`shadow-config/src/lib.rs:1373-1374` |
| CTX-5 | P4 | `prune_orphaned_tool_calls` 的 `if index < self.sent_count { self.sent_count -= 1 }` 不可达：`is_orphan` 已要求 `index >= sent_count`，删除只发生在 `is_orphan` 为真时 | `context/mod.rs:225`、`:251-253` |
| CTX-6 | P4 | `mark_prefix_sent` 文档写"freezes the first `count` messages"，实现是 `count.max(self.sent_count)` 单调钳制——传更小的 count 静默无效（实测 4 → `mark_prefix_sent(1)` 后仍 4）。当前调用点都在 fresh store 上，属 API 陷阱 | `context/mod.rs:156-164` |
| CTX-7 | P4 | `Latch::values_hash` 用 `serde_json::to_vec(...).unwrap_or_default()` 静默吞序列化失败：失败即 `fnv1a(&[])` = 空集哈希，所有门闩翻转都会退化成"空集"从而误归因。`BTreeMap<String,String>` 实际不可失败，但形态是"静默降级"而非响亮失败 | `context/mod.rs:100-104` |
| CTX-8 | P4 | schema 双层缓存：`AgentLoop.schema_memo` 才是"会话内只序列化一次"的实现者，`ContextManager::schema_cache` 只是缓存调用方已序列化好的字节（文档却说"computing it once per toolset"）；`wire_prefix`/`tool_schema` 均无生产调用 | `context/mod.rs:347-357`；`agent/turn.rs:2187-2196` |
| CTX-9 | P4 | 文档漂移两处：`Latch` 结构体文档"the first value written for a key sticks until reset"被 `set`（覆盖写）打破（`set` 自身有说明，结构体级没有）；`MessageStore::revision` 文档称"monotonic … every structural change"，但 `mark_sent`/`mark_prefix_sent` 不改它、重建 store 归零 | `context/mod.rs:57`、`:59`、`:166-172` |

## 详细发现

### CTX-1（P2）prune 的"部分回填"形态产出 wire 非法的 store，且与 064 的 resume 语义分叉

`prune_orphaned_tool_calls` 的文档把要防的形态写得很清楚（`context/mod.rs:204-212`）：整轮超时切断工具段 → 留下"无匹配 tool 结果的 unsent 公告"→ 续轮请求发"无匹配 tool 消息的 tool_calls"→ **provider 400，permanent**。判定与修法（`:222-254`）：

```rust
let is_orphan = index >= self.sent_count && role == "assistant" && !call_ids.is_empty()
    && { backfilled < call_ids.len() };
if self.messages[index].content.is_some() { self.messages[index].tool_calls = None; }
else { self.messages.remove(index); }
```

`backfilled` 是"紧随其后的连续 `tool` 运行段中 id 命中的条数"，所以"部分命中"（`0 < backfilled < len`）也判为孤儿——但**修法只处理公告，不处理已经落地的 tool 消息**。实测（`/tmp/ctxprobe`，公开 API）：

```
case1 before: ["user", "assistant[calls=a,b]", "tool[id=a]"] sent_count=0
case1 after : ["user", "tool[id=a]"] sent_count=0          # 无正文公告被删，tool(a) 留下
case2 before: ["user", "assistant[calls=a,b]", "tool[id=a]"] sent_count=0
case2 after : ["user", "assistant", "tool[id=a]"] sent_count=0   # 有正文公告 calls 全清，tool(a) 留下
```

两种形态都留下"没有 assistant `tool_calls` 承载的 `tool` 消息"——与函数文档的"the request stays well-formed"相反，其后果与它自己要防的 400 属同一量级（DeepSeek/OpenAI 兼容端点要求 `tool` 消息回应对应 `tool_calls`；Anthropic 要求 `tool_result` 紧随 `tool_use`），且 store 不自愈：下一轮 prune 不再命中（公告已消失／`tool_calls` 已空），**每次续轮都带这条非法消息**。

触发链（代码交叉，生产可达）：

1. `execute_tool_calls` 先逐个派发 `pre_tool_use` hook；被拒调用进 `hook_denials`（`agent/turn.rs:1268-1290`）。
2. `backfill_hook_denials` 在 **orchestrator 之前**调用（`agent/turn.rs:1351`），立刻把被拒调用的 `tool_result` **消息** push 进 store（`:1166`）并 emit `ToolResult` 事件（`:1185`）——这是唯一在"批量中途"就落到消息 store 的 ToolResult。
3. orchestrator 批跑剩余调用；`with_turn_timeout` 包住整个 `drive_turn`（`agent/turn.rs:361-365`），超时把 future 丢掉 → 剩余调用的结果一个都没有，且 `mark_sent()`（`:852`）没走到。
4. 下一轮 `run_turn` 起始 `prune_orphaned_tool_calls`（`agent/turn.rs:237`）→ 上表形态。

同一事件形状在 **resume 路径**（064 的落点）走的是另一套语义：`shadow-cli/src/run.rs:715` 的 `.filter(|call| self.resolved.contains(&call.id))` 让公告**只保留已解析的调用**，产出 `assistant_tool_calls[a] + tool(a)`，well-formed（`specs/shadow-064` 的"部分解析批量只保留已解析调用"场景）。064 的已定决策写着"不改 `prune_orphaned_tool_calls` 的 unsent-only 语义……有正文的悬挂段保留正文（纯 assistant text，`tool_calls` 清空），与进程内 prune 语义一致"——**这个"一致"只对零结果形态成立**，部分回填形态两条路径分叉，而 064 只修了 resume 侧。

另有一条不必经 hook 的同族窗口：`emit_outcome_results` 逐条 push 消息、每条之间 `emit_event().await`（`agent/turn.rs:1629-1724`），整轮超时若落在该循环内，同样产出"前 k 条结果已落地、其余未落地"的部分回填。窗口比上一条窄，但存在。

**建议**：把 prune 的修法与 064 对齐——对孤儿公告，若 `backfilled > 0` 则把公告的 `tool_calls` **改写成已命中的子集**（保留 + 有正文则保正文），只有 `backfilled == 0` 时才删消息/清 calls；不要留下任何 `tool` 消息失去承载。守卫补一条部分回填用例（`[assistant(a,b), tool(a)]`）断言"任何 `tool_calls` 非空的 assistant 消息，其后紧邻 tool 段覆盖其全部 call_id"（可直接复用 064 的不变量措辞），并把"孤儿判定"与"修法"同时覆盖，避免"判定抓到了、修法没跟上"。

### CTX-2（P3）门闩重置范围：模块内两处注释与合约 190 相反

同一模块里存在两种互相矛盾的措辞：

- `context/mod.rs:5`（模块头）：`mutable flags are latched until \`/clear\` or \`/compact\``；
- `context/mod.rs:106`（`Latch::reset`）：`/// Resets all latched flags (\`/clear\` / \`/compact\`).`；
- `context/mod.rs:402-410`（`ContextManager::reset_latches`）：`/// Resets all latched flags (\`/clear\` only). \`/compact\` deliberately RETAINS the latch table (contract 005 revision 2026-09-12)`；
- 生产行为：`end_session_compact(true)`（clear 路径）才 `reset_latches()`（`agent/compaction.rs:216`），`end_session_compact(false)`（compact 路径）刻意不清。

合约侧无歧义：`specs/shadow-190` 与 `doc/prd.md:527` 都写"`/clear` 时重置、`/compact` 保留不清"，并给出理由（清则指纹翻回空集、对压缩前基线误归因 `LatchFlipped`）。190 的 Phase 3 评审修复轮明确记档过这条教训："`set_effort` rustdoc 误称『/clear and /compact reset the latch』——注释与决策句同步修正**防维护者按注释把正确代码改错**"。本面残留的两处正是同一句的旧形态，且 `Latch::reset` 是**被 `/compact` 路径上的将来调用者最容易看到的那一层文档**（它就在原始语上）。

同类残留还有 `doc/prd.md:153`（"`/clear` 与 `/compact` 才重置"后接括号更正），属同一处措辞未收尾。

**建议**：`context/mod.rs:5` 与 `:106` 改为"`/clear` 重置；`/compact` 保留（合约 190）"，并可在 `Latch::reset` 上直接加重定向句（"the production reset point is `/clear` only"）；`doc/prd.md:153` 顺带收口。若有结构性守卫的习惯，可加一条"模块内出现 `/compact` 与 `reset` 同句即为红"的文本守卫。

### CTX-3（P3）005 的 critical 场景绑定在生产零调用的 `wire_prefix` 上

`ContextManager::wire_prefix`（`context/mod.rs:359-370`）的文档自称"The byte-stable request prefix: system prompt + current date + tool schema"，实现是三段**无分隔符**拼接。实测：

```
wire_prefix = "SYS2026-09-23T02:30:58.500641807+00:00SCHEMA"
```

但生产路径**从不调用它**：

- `build_request` 发的是"`system` 角色消息 + `messages` + `tools`"（`agent/turn.rs:2107-2170`），`current_date` 根本不进请求体（它以 `Today's date: …` 文本形式进的是 `prompt` 层，见 `shadow-cli/src/run.rs:2755`、`shadow-sdk/src/harness.rs:178` 的 `.date_naive()`）；
- `prefix_fingerprint` 逐节独立哈希（`agent/turn.rs:2214-2225`），与 `wire_prefix` 的拼法无关；
- 全仓 `.wire_prefix(` 的调用点只有 `context/mod.rs` 自己的 8 处测试；`shadow-cli/tests/invariant_guards.rs:192-196` 已把它登记为 "debugging/introspection accessor over the frozen prefix"（即项目自己承认它是死面）。

代价在**验收证据面**：005 的 critical 场景"跨轮前缀字节一致"过滤 `test_wire_prefix_bytes_stable_across_turns`，而全仓同名测试只有 `context/mod.rs:439` 一处（agent 侧那条叫 `test_wire_prefix_stable_across_turns`，只比对指纹小节）；005 的第三个场景"工具集变更触发前缀重建"过滤 `test_toolset_change_rebuilds_prefix`，同样只有 `context/mod.rs:464` 一处。于是 005 七个场景里有两条（含唯一 critical）**只在一个没有任何生产调用者、且字节语义与真实请求不同构的函数上被证明**。039 禁止删这个 API（"诊断与测试依赖"），所以问题不在"函数该不该在"，而在场景该绑到哪。

**建议**：把 005 这两条场景的过滤改绑到真实的请求面前——现成的骨架已有（`agent/mod.rs:5458` 的 `test_wire_prefix_stable_across_turns` 用 ScriptedProvider 跨轮比对指纹小节），把它加一条"跨轮捕获请求、断言 `messages[0]`（system）与 `tools` 段逐字节一致"即可让 critical 场景落在生产路径上；`wire_prefix` 文档同步降级为"introspection helper（非 wire 请求字节）"，或直接从 005 场景表除名。顺带把 `test_toolset_change_rebuilds_prefix` 也改绑（可断言语义：`toolset_changed_rebuild` 后 `schema_bytes()` 变化 → 指纹 `tool_schema` 节变化）。

### CTX-4（P3）小窗口预算静默退化：`threshold = 0`，每轮都压缩

`ContextBudget::new`（`context/mod.rs:39-48`）实现合约给的公式：`effective = window - min(20k, window)`、`threshold = effective.saturating_sub(13k)`。由于 `saturating_sub`，**window ≤ 33_000 时 threshold 落在 0**，而 `over_threshold` 是 `>=`（`:52-54`）、`Compactor::should_compact` 就是它（`compaction/mod.rs:419-421`）、`used_tokens` 恒 ≥ 0。实测：

```
window=   20000 effective=      0 threshold=      0 reserve=4000 over(0)=true
window=   33000 effective=  13000 threshold=      0 reserve=4000 over(0)=true
window=   1000 effective=      0 threshold=      0 reserve=4000 over(0)=true
```

三个可观测后果：(1) 自动压缩在**每一轮**都触发（每轮白付一次摘要请求 + `mark_post_compact`，稳态命中率窗口被反复排除）；(2) `effective_window = 0` 时 176 的 ctx 快照分母为 0；(3) `output_reserve = 4000` 可大于整个窗口。配置侧只校验"正整数"（`shadow-config/src/lib.rs:1353-1359`、`:1373-1374`），所以 `[provider.<name>] context_window = 32768`（本地/小模型常见）是**合法且静默**的。

**建议**：在解析链或 `ContextBudget` 构造处加一条下界守卫——要么拒绝（或告警）"resolved window < RESERVED_FOR_SUMMARY + AUTOCOMPACT_GUARD"的配置，要么把阈值改成 `max(threshold, k * effective_window)` 的比率形态（避免小窗口下"安全余量 > 窗口"的算术无意义）。无论取哪条，都应显式记入 005/144 的措辞，而不是留给 `saturating_sub` 兜底。

### CTX-5 ~ CTX-9（P4）卫生项

- **CTX-5 死分支**：`prune` 的 `else` 臂里 `if index < self.sent_count { self.sent_count -= 1 }`（`context/mod.rs:251-253`）不可达——`is_orphan` 的第一项就是 `index >= self.sent_count`（`:225`），删除只在 `is_orphan` 为真时发生。它暗示的意图（"删掉 sent 边界以下的消息要把边界左移"）与"冻结前缀永不被 prune"（052/112 的 unsent-only 语义）本就冲突，建议直接删该分支或加注释说明为何结构上不可达。
- **CTX-6 `mark_prefix_sent` 单调**：`:162-164` 是 `count.max(self.sent_count).min(len)`，而文档写"Freezes the first `count` messages"。实测 `mark_prefix_sent(4)` 后再 `mark_prefix_sent(1)`，`sent_count` 仍是 4、`unsent()` 仍 1 条。当前三个调用点（`agent/turn.rs:586`、`agent/compaction.rs:759`、测试）都在 fresh `MessageStore` 上，所以无实害；但 API 名/文档承诺的是"设为 count"，实际是"至少 count"，将来在已有 store 上做"缩小冻结前缀"会静默无效——建议文档改成 monotonic 语义（或直接断言 `count >= self.sent_count`）。
- **CTX-7 `values_hash` 静默降级**：`:100-104` 的 `serde_json::to_vec(&*values).unwrap_or_default()`。`BTreeMap<String,String>` 不可能序列化失败，但失败路径的语义是"所有门闩 = 空集哈希"，即把任何破缓存都退化成不可归因。同模块其它锁都用 `expect("… not poisoned")` 响亮失败，这里风格不一致；建议改成 `expect("latch table serializes")` 或返回 `Option` 由调用方决定。
- **CTX-8 schema 双层缓存**：真正实现"会话内只序列化一次"的是 `AgentLoop.schema_memo`（`agent/turn.rs:2187-2196` 先读 memo，miss 才 `registry.schema_json()`），`ContextManager::schema_cache`（`:347-357`）拿到的是**已经序列化好的字节**，它只做"字节相等则回原值"的比对——文档 `computing it once per toolset` 与 `serialized once and cached`（`:4`）都不准确。039 要求的是"经 ContextManager 取字节"，这点满足，但两个缓存层的职责应在文档里分清，否则后来者会以为 manager 那层挡掉了序列化。
- **CTX-9 两处文档漂移**：`Latch` 结构体文档"the first value written for a key sticks until reset"（`:57`）已被 `set`（`:74-84` 的覆盖写）打破，结构体级却仍按"锁定型"描述（`set` 自己写明了，但读者先看到结构体注）；`MessageStore::revision` 文档称"bumped on every structural change (push / mutate / prune)"，`mark_sent`/`mark_prefix_sent` 不改它、重建 store 时归零（`:162-164`、`:166-172`）。当前唯一消费者 `build_request` 的 `RequestCache` 在每次 store 重建处都被显式清空（`agent/turn.rs:2118`、`agent/compaction.rs:1040`、`ensure_role_alternation` 后 `run_turn` 的 `request_cache = None`），所以归零暂无实害——但"revision 单调"这条承诺在跨 store 实例时并不成立，值得在文档里限定作用域。

## 邻接发现（本面之外，路上撞见，未计入编号）

`crates/shadow-core/src/agent/mod.rs:1026-1033` 有一段**孤儿文档注释**：内容是"Replaces the text body of the LAST user message (contract 184 F6)…the memo invalidation rides the revision counter the same way `push` does"，但紧跟其后的函数是 `pub fn ctx_snapshot`（`:1038-1041`）——全仓不存在被它描述的函数（`rg replace_last_user` 无命中）。`cargo doc` 会把这段说明渲染成 `ctx_snapshot` 的文档。属 `agent` 面的文档卫生，不在本次范围，记录备查。

## 验证与未覆盖

**实跑**：`cargo test -p shadow-core --lib -- context::` → `12 passed; 0 failed`（`test_wire_prefix_bytes_stable_across_turns`、`test_system_prompt_frozen_in_session`、`test_toolset_change_rebuilds_prefix`、`test_latch_locks_flags`、`test_tool_schema_serialized_once`、`test_assistant_message_immutable`、`test_timeout_store_recoverable_via_mutate`、`test_prune_orphaned_tool_calls`、`test_context_over_threshold_compacts`、`test_budget_constants`、`test_schema_cache_hit_no_rebuild`、`test_schema_cache_invalidates_on_toolset_change`）。**结论：CTX-1 ~ CTX-9 全部是现有测试未覆盖的面**，无一条与之冲突——尤其 `test_prune_orphaned_tool_calls` 只覆盖"零结果"孤儿（call-1 无结果被删、call-2 有正文无结果被清、call-3 全解析不动），没有 `backfilled > 0` 的部分回填用例，这正是 CTX-1 逃逸的原因。

**定点实证**：`/tmp/ctxprobe`（`shadow-core`/`shadow-provider` path 依赖，跑完即删，仓库零改动）复现：CTX-1 两种形态的孤儿 tool 消息（`["user","tool[id=a]"]` 与 `["user","assistant","tool[id=a]"]`）、CTX-4 的 `threshold = 0`／`over_threshold(0) = true`（window = 1000/4000/20000/20001/33000 五档）、CTX-2 的文档事实（UTC 日历日在本地 00:30+08 时给出 `2026-09-22`）、CTX-6 的单调钳制（4 → `mark_prefix_sent(1)` 仍 4）、CTX-3 的 `wire_prefix` 字节（`"SYS2026-09-23T02:30:58.500641807+00:00SCHEMA"`）、CTX-7/CTX-9 的门闩表哈希行为。

**未覆盖**：全量 `cargo test`/`clippy`/`agent-spec lifecycle` 未跑；`agent`·`compaction`·`diagnostics` 本体未审（CTX-1 的触发链、CTX-4 的 `should_compact`、CTX-8 的 `schema_memo` 只核对了与 context 面的接口与数据来源）；CTX-1 **未构筑端到端复现**（需要"PreToolUse hook 拒绝一个调用 + 慢工具 + 整轮超时"的组合夹具，本次只做到公开 API 层的形态实证 + 触发链代码交叉，故严重度按 P2 而非 P1 记）；`shadow-core` 的 `agent` 侧既有 `test_turn_timeout_covers_tool_execution` 是否已顺带覆盖该形态未逐条核对；`doc/prd.md`／`doc/hld.md` 的检索只做了 context 相关关键词，未通读。
