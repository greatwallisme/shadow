# 审核报告：shadow-core / agent 面（`src/agent/` + `src/subagent/`）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-22 |
| 审核方式 | 静态审查（逐行读完全部生产代码 + 合约比对 + 跨 crate 装配/消费点核对）＋ 定点实证复现（临时单测注入 `agent/mod.rs`、`subagent/tests.rs`，跑完即删；两文件已核验与 HEAD 逐字节一致） |
| 审核范围 | `crates/shadow-core/src/agent/`（mod/events/turn/compaction/hooks/title）+ `crates/shadow-core/src/subagent/`（mod）全部生产代码；`src/agent` 的测试与守卫仅作覆盖度核对；跨 crate 只核对装配/消费点 |
| 规模 | 生产 ≈ 8000 行（agent 面 6000：mod 1347 / turn 2211 / compaction 1062 / hooks 750 / events 494 / title 136；subagent 1962）；测试 ≈ 18200 行（agent mod.rs 12870 + subagent/tests.rs 5330 + title 36） |
| 参照合约 | 002/005/006/020/026/027（主干）+ 038/044/048/051/052/062/066/068/075/076/091/095/099/102/104/107/112/115/117/136/137/143/144/147/**148/149**/150/153/155/158/160/162/163/**169**/172/173/174/176/178/179/181/184/**187/188**/189/191/197/198/199/**200**/201/204/208/209/213/215/216/217/219 |
| 需求追溯 | REQ-SHADOW-001/002/008/015/019；PRD §1.3、§7.1 |
| 未做 | 未跑全量 `cargo test`/`clippy`/`agent-spec lifecycle`；未审 `src/tools`、`src/tooling`、`src/compaction`、`src/context` 本体（仅在 agent 行为依赖处引用其函数） |

**严重度定义**：P1 = 合约违反 / 崩溃 / 持久化数据错误，且已在生产装配路径上可达；P2 = 明确缺陷（行为错误或成本损失），有实证或强代码依据；P3 = 健壮性 / 文档-实现漂移 / 边界待定夺；P4 = 卫生问题。

## 结论

主循环的**纪律面质量很高**：单源纪律（`next_seq` 事件序列、`prefix_fingerprint`、`compose_child_prefix`、`RestrictedGate`）、缓存前缀法（system prompt latch + schema memo + latch 哈希 + 只追加的尾部通道）、取消/超时的 epoch-guarded 协议与抢救面、子代理失败也带走完整记录集（`FailedWithRecords`）、结构守卫（148 裸构造守卫、155 delta 形态守卫、187/188 记录 harvest 测试）都在，且注释把「为什么」写得非常清楚——绝大多数可疑点读下去都有合约出处。

问题集中在三个断面：

1. **装配面的「字段裁剪」**：`wire_runtime_capabilities_tuned` 给子代理运行时发的 base context 只搬 6 个字段，而 `child_context_for` 会克隆 15 个字段——于是 ssh / web_search / 命令前缀 / 检查点引擎 / LSP edit 同步 / 审批 gate 在**所有生产入口**（interactive/run/rpc/serve/SDK）都到不了子代理，而 pin 这些继承的单元测试用「直连 `SubagentRuntime::new` + 全字段父上下文」构造，全部绿灯（AG-1）。
2. **子代理记录转发面**：live relay 无条件改写 `origin`（把孙代理记录贴成子的身份），而父循环去重账本用 `(subagent_id, ts)` 且**命中即删除**——重放（harvest re-offer）一消耗 key，drain 面就会把已投递记录再发一次。误归因与重复行都已实证（AG-2）。
3. **上下文塌缩的坐标生命周期**：会动 store 形状的路径有 6 条——整体替换 4 条（`clear_session` / 手动 `compact_session` / `compact_partial_session` / `apply_compaction_outcome`）、`collapse_drain` 自身提交、以及两条原地增删（`ensure_role_alternation` 插入、`prune_orphaned_tool_calls` 删除）——清理或重映射 staged span 坐标的只有前 4 条里的 3 条 + drain：手动 `/compact` 漏清了，下一回合请求视图就用陈旧 span 静默丢内容，甚至 `collapse.rs:188` 越界 panic（AG-3）；两条原地增删完全不维护坐标（AG-5）；而 staging 本身没有「已 stage」检查，每个回合边界都会把同一段重复 stage 一次并重复发摘要请求（AG-4）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| AG-1 | **P1** | 生产装配把子代理 base context 裁到 6 字段，ssh + ssh 会话槽 / web_search / bash 前缀 / file_history / lsp_edit / approval 全部丢失——违反 124 R7、156、193、169(critical)，而单测用直连构造全绿 | `subagent/mod.rs:1915-1919`（vs `child_context_for` `:462-560`） |
| AG-2 | **P1** | 子代理 live relay 无条件覆写 `origin`（孙代理记录被贴成子代理身份，含 usage/stop），且 `(subagent_id, ts)` 去重账本「命中即删」使 drain 重复投递已发记录（父事件流/JSONL 双行）——违反 187 归因与「每记录恰一次」 | `subagent/mod.rs:1098-1126`、`agent/events.rs:166-200` |
| AG-3 | **P1** | 手动 `/compact`（`compact_session`）不 `collapse_store.clear()`：下一请求把陈旧 span 投影成 marker → 静默丢弃重建后的摘要/keep 段；span 起点越过 store 长度时 `collapse.rs:188` panic（复现：`range end index 5 out of range for slice of length 2`） | `agent/compaction.rs:241-329`（姊妹路径 `:358`、`:998` 均有 clear）；`compaction/collapse.rs:172-200` |
| AG-4 | **P2** | staging 无「该段已 stage」判定：同一 span 在每个回合边界重复 stage（实测 3 次 → 3 份 `(1,5)`，savings 24）→ 每回合多发一次摘要 API 请求、请求视图多枚 marker、ctx% 与 auto 触发被重复扣减 | `agent/compaction.rs:622-700`、`compaction/collapse.rs:72-76` |
| AG-5 | **P2** | staged span 坐标只有「重建即清」没有「位移即改」：`ensure_role_alternation` 插入 filler、`prune_orphaned_tool_calls` 删除消息都不调整坐标 → 投影替换到错误区间（静默错内容） | `agent/turn.rs:509-616`、`context/mod.rs:213-261` |
| AG-6 | **P2** | 026「结果以 **user 角色**消息注入主线」在生产不可达：`result_message` 只被测试调用，真实注入面是 `tool` 角色 tool_result（合约漂移 + 死公共 API） | `subagent/mod.rs:1689`、`agent/turn.rs:1717-1719` |
| AG-7 | **P3** | 去重键与 relay 游标都用 `ts`：键不唯一（同 ts 两条记录互相吞/误判为重放），游标 `ts <= last_ts` 会整批跳过同 ts 记录；且两处注释仍写「(subagent id, seq) 对」 | `agent/events.rs:156-200`、`subagent/mod.rs:1110-1124`、`:1190`、`:1337` |
| AG-8 | **P3** | `mod.rs:1026-1033` 是一段陈旧 doc 注释：`replace_last_user_message`（184 原地修订已删）的说明仍挂在 `ctx_snapshot` 之上 | `agent/mod.rs:1026-1040` |
| AG-9 | **P3** | `parent_envelope` 用 `session_clock()`（新建 SystemClock）而非 loop 注入的 `self.clock`；`session_clock` 的 doc 声称「与 loop 自身事件同一时钟」——注入固定时钟时二者不同源 | `agent/events.rs:370-378`、`agent/mod.rs:49-56` |
| AG-10 | **P3** | 172 惰性指令 / 184 F6 hook 附加上下文注入是「外部字节直进模型上下文」的通道，不经 `sanitize_for_model_context`（当前按「operator 可信」成立：hooks 命令为安全键、惰性通道仅受信项目开——政策一旦放宽即成注入面） | `agent/turn.rs:1806-1870`、`agent/hooks.rs:540-600` |
| AG-11 | **P4** | `ControlCommand`（002 控制面词汇）零消费者，控制面实际由方法实现 | `agent/mod.rs:69-76`、`lib.rs:24` |
| AG-12 | **P4** | `conversation_tail_text` 逆序拼接（最新在前），标题请求读到的对话是倒序文本 | `agent/title.rs:34-58` |

## 详细发现

### AG-1（P1）子代理 base context 被裁成 6 字段，四份合约的可继承能力在生产路径上全部缺失

生产装配（interactive/run/rpc/serve/SDK 共用，`invariant_guards.rs:899-935` 钉死了「三入口只走这一个点」）：

```rust
// subagent/mod.rs:1915
let mut base = ToolContext::new(context.cwd.clone(), context.spill_dir.clone());
base.permission.clone_from(&context.permission);
base.sandbox.clone_from(&context.sandbox);
base.accepts_images = context.accepts_images;
base.timeout = context.timeout;
let runner = Arc::new(cli_runtime_tuned(..., Arc::new(base), ...));
```

而运行时构造子上下文时是从 **base** 逐字段克隆（`child_context_for`，`:462-560`）：`ssh`、`ssh_session`、`bash_command_prefix`、`web_search`、`file_history`、`lsp_edit`、`approval` —— 这 7 个字段在 base 里恒为 `None`，克隆等于没克隆（`question` 不在克隆列表里，属**有意**不继承：`AskUserQuestion` 由 `main_agent_only` 结构性挡在子注册表之外）。

调用方（`shadow-cli/src/run.rs:1487 gated_context`）确实把它们都装配好了：`context.with_ssh(...)`、`with_bash_command_prefix(...)`、`with_web_search(...)`、`with_file_history(...)`、`attach_lsp_faces(...)`、`with_approval(...)`（interactive），随后**原样**传入 `wire_runtime_capabilities_tuned`（`run.rs:3228`、`interactive.rs:536`、`rpc.rs:318`、`serve.rs:235`、SDK `harness.rs:113`）。

被违反的合约条款（逐条原文）：

- **124 R7**：「subagent 上下文复制 ssh：子代理内 ssh 工具可达，与父会话复用同一缓存槽；**漏复制 = 子代理内 ssh 恒报「no [ssh] section」的半完成形态**」（覆盖测试 `test_subagent_context_carries_ssh`）。生产现况正是这个半完成形态：`builtin_registry` 无条件注册 `ssh`（`tooling/mod.rs:36`），子注册表按 allow/deny 透传（`child_registry_at_depth`），子上下文 `ssh == None` → `tooling/mod.rs:1915-1926` 恒返回 `SshConfigError::Unconfigured`。
- **156**：「子代理经 `child_context_for` 逐字段克隆新增 web target 字段自然继承」——父注册了 `web_search`（有搜索密钥时）时，子代理工具表里带着它却永远报未配置（`ctx.web_search == None`）。
- **193**：「备份挂在 tooling 执行层单点，**188 subagent 扇出的编辑同点覆盖**」（场景 `test_subagent_edits_are_tracked`）——子代理的 `edit`/`write` 落不到 `file_history`，`/rewind`（193）无法覆盖子代理写过的文件。
- **169（critical 场景 `test_shared_gate_park_emits_signal`）**：「subagent 的 ask 可见：task 子代理内的 bash 判 Ask 且子 loop event bus 无人订阅，当其 park 到共享 `DialogApprovalGate`，Opened 通知照发」——子上下文没有 `approval`，ask 判定走 `approve_or_cancelled` 的无 gate 分支**直接拒绝**，交互式 TUI 里子代理的待批命令静默变成 "denied by approval"，弹窗永不出现。

**为什么单测全绿**：`subagent/tests.rs:152/194/219/1482` 等测试自己 `SubagentRuntime::new(provider, registry, Arc::new(parent_full_context))` 直连构造，父上下文是全字段的，于是 `child_context_for` 的克隆当然成立；而唯一走生产装配的测试（`:1845 test_wire_runtime_shares_resolved_window`）只断言 compactor 窗口，不断言任何继承字段。`invariant_guards.rs:899-935` 只检查 `shared.subagent = Some(` 与 `with_compactor(` 两个串。

**影响**：子代理的 ssh / web_search 面在生产恒不可用（且错误信息指向「没配 [ssh]」——误导性归因）；子代理编辑不进检查点（193 的覆盖主张落空）；子代理编辑不同步 LSP（204 的 lsp_edit 继承注释、以及主循环随后基于陈旧 server 状态出诊断）；子代理 bash 丢 operator 前缀（129）；交互式下子代理待批命令直接拒绝（169）。这些能力全部**只有测试里存在**。

**建议**：把 `base` 由「6 字段白名单」改为「父上下文副本」——`(**context).clone()`（`subagent` 槽随后由 `child_runner_for` 显式装配；子 context 的 `cancel` 是 `ToolContext::new` 给的新槽，不受 base 影响；`lsp_diagnostics` / `skill_gate` 本就在 `child_context_for` 的克隆列表之外，合约要求的「不继承」仍由结构性缺席保证）。白名单形态的根本问题是「新增可继承字段时不会有人回来加一行」，而副本形态把默认值改成「继承」，正好符合 124 R7 / 156 / 193 的表述。

同时补一条**走生产装配**的守卫：用 `wire_runtime_capabilities_tuned` 构造 runtime，再断言 `child_context_for(spec, 1)` 携带 ssh / ssh_session / web_search / file_history / lsp_edit / approval（照 `test_subagent_context_carries_ssh` 的断言，但换成生产入口）——现有直连构造的测试保留，二者一起构成「字段映射」与「装配」两层覆盖。

### AG-2（P1）live relay 覆写 origin + 「命中即删」账本：归因错乱与重复投递

两条独立的机制在同一个「子代理记录 → 父事件流」管道里各自出错：

**(a) relay 无条件改写身份**（`subagent/mod.rs:1098-1126`）：

```rust
for record in snapshot.iter() {
    if last_ts.is_some_and(|ts| record.ts <= ts) { continue; }
    let mut event = record.clone();
    event.turn_id.clone_from(&subagent_id);   // 子代理自己的 id
    event.origin = Some(origin.clone());      // 无条件贴成子的 origin
```

同一文件的 `attribute_tail`（`:1320`）明确写着反规则：「events that ALREADY carry an origin —— 孙代理 spawn 的记录 —— keep their own identity. Stamping the child's origin over them would collapse the spawn tree back into the positional inference the contract-187 drain rewrite just removed.」——relay 恰恰做了这件事。

实证（临时 test，runtime 级，孙代理在中途 stream 一段后再停顿，使子的 relay 在自己的 100ms tick 上抓到孙代理记录）：

```
live_channel_order:
  d2 TextDelta(inner-a) ts=…368407
  d2 TextDelta(inner-a) ts=…368407     ← 双份
  d2 TextDelta(inner-b) ts=…869677
  …
  d1 TextDelta(inner-b) ts=…869677     ← 同一记录（同 ts）被贴成 d1
  d1 TurnUsage  … / d1 TurnCompleted … / d1 Usage(rounds=1) … / d1 Stop(ok=true)   ← 孙代理的 usage/stop 被贴成子的
```

后果：父会话流里出现**假的子代理生命周期**（子代理 rounds 应为 2，却多出一条 rounds=1 的 usage 与一条与其无关的 stop），而 `SubagentUsage` 这一 kind 按 187-F23 刻意不携带 in-kind 归因（origin 是唯一归因面），所以这些行在 JSONL / `/status` / 211 run-log 上无法与真实记录区分。

**(b) 账本 remove-on-match 使 drain 重复投递**（`agent/events.rs:166-200`）：relay 投递 → 插 key；harvest 把整批记录**再**推一次（`live_send`）→ 命中 → `remove` 并跳过；随后 drain 面（`runner.drain_events()`）看到同一记录 key 已不在集合 → **再发一次**。注释写的「每个 key 恰好被消费一次」假设只有两个投递面，实际有三个（relay / harvest re-offer / drain）。

实证（临时 test，父循环端到端，走 `wire_runtime_capabilities_tuned` 真装配）：

```
child_text_copies=1   child_turn_started=2   origin_records=7
```

子代理自己的 `TurnStarted` 在 `run_turn` 返回的事件向量里出现 **2 次**（该记录进了 relay 的窗口）；只在 relay 窗口之外产生的 `TextDelta(child reply)` 出现 1 次。runtime 级模型化账本也显示 drain 会重发 12 条记录（含孙代理的全部早期记录）。CLI 把 `run_turn` 的向量持久化进会话 JSONL、TUI 也按它渲染时间线，所以**重复行会落盘**；委托越长，被 relay 覆盖的记录越多，重复比例越高。

**建议**：
1. relay 复用 `attribute_tail` 的规则（仅当 `event.origin.is_none()` 才贴子身份，且不改 turn_id），或干脆不贴（保留记录自身 origin）；
2. 账本改为「插入即判」语义（`if !set.insert(key) { return; }`），并按 spawn 生命周期清理（记录 key 时带上 subagent_id，在该 spawn 的 drain 完成后批量删除），这样重放被正确吞掉而 drain 仍能识别「已投递」；
3. 补一条端到端守卫：嵌套委托（depth 2）+ live 通道 → 断言父 `events` 里每条 child/grandchild 记录的 `(origin, ts)` 唯一且 depth 正确（现有 `test_subagent_events_forwarded_live` 只在 runtime 层读通道，`test_grandchild_records_survive_parent_drain_without_rewind` 只走 drain 面，两个面从未同时激活）。

### AG-3（P1）手动 `/compact` 漏清 collapse store：陈旧坐标静默丢内容 / 越界 panic

store 重建共 6 条路径，清除坐标的有 4 条：`clear_session`（`mod.rs:992`）、`apply_compaction_outcome`（auto/micro/recovery，`compaction.rs:998`）、`compact_partial_session`（`compaction.rs:358`）、`collapse_drain`（自身提交）；**`compact_session`（手动 `/compact`，`:241-329`）没有**——而它与另外两条是同一段重建逻辑的**三份拷贝**（inline 重复），漏的正好是这一份。

投影函数对越界不做防御（`compaction/collapse.rs:172-200`）：

```rust
if start > cursor { projected.extend_from_slice(&messages[cursor..start]); }  // :188 直接切片
```

实证（临时 test，模拟手动压缩后的短 store）：

- 陈旧 span `(1,9)` + 重建后 2 条消息 → 请求变成 `["[summary of the session]", "[collapsed context]\nstale"]`：**重建出来的摘要之后的 keep 段被整段丢掉**，wire 上留一枚指向不存在内容的 marker（`build_request` 把 `cursor = max(cursor, end)` 推到 len 之外，尾部直接不追加）；
- 陈旧 span `(5,9)` + 同一 store → `panicked at collapse.rs:188: range end index 5 out of range for slice of length 2`（`build_request` 在 `run_turn` 内被调用 → 整个回合 panic）。

可达性核对：需要在手动 `/compact` **之前**存在 staged span（`collapse_enabled` 在生产装配恒开——`wire_runtime_capabilities_tuned` 调 `.with_collapse_enabled()`；默认 staging 阈值 = auto 阈值的 70%，长会话或调低 `collapse.stage_tokens` 即可触发）；然后 TUI `/compact`（`interactive.rs:1178`）或 rpc `agent.compact`（`rpc.rs:694`）都走 `compact_session`。作者已经意识到这个危险类：`test_clear_session_resets_collapse_store` 的注释写着「一个陈旧 span 会在下一回合切片越界」——只是同类守卫没有覆盖 `/compact`。

**建议**：
1. 把「store 被替换的收尾动作」抽成单一 helper（清 collapse store / 丢 `usage_anchor` / 丢 `request_cache` / 记 `rebuild_head_len` / `mark_sent` / publish），三条重建路径共用——这正是本仓「单源纪律」的一贯做法，漏项也会被类型/结构守卫挡住；
2. 投影函数对越界 span 加防御（`start > messages.len()` 或 `end > messages.len()` 时跳过该 span 并留一条诊断），把「坐标失效」从 panic 降级为可观测；
3. 补 `test_manual_compact_resets_collapse_store`（与 `test_clear_session_resets_collapse_store` 同型）。

### AG-4（P2）staging 无「已 stage」判定：每个回合边界重复 stage 同一 span

`collapse_stage_at_boundary`（`compaction.rs:622-700`）每次都重新扫描 store 取**第一个**候选（`collapse_span_candidates(...).into_iter().next()`），既不排除已 staged 的区间，也不看 `collapse_store`：

```rust
let Some((start, end)) = collapse_span_candidates(messages).into_iter().next() else { return; };
…
if span_tokens < threshold { return; }
…
self.collapse_store.stage(CollapseSpan { seq_range: (start, end), summary, savings });
```

现场（临时 test，`collapse_stage_at_boundary` 连调 3 次）：

```
TMP_A ranges=[(1, 5), (1, 5), (1, 5)] savings=24
```

即：3 次边界 → 3 份同一区间 span。影响三层：

1. **成本**：每次边界都要为同一段发一次 staging 摘要请求（一段几十万 token 的正文 × 每回合一次），而 `COLLAPSE_MAX_SUMMARY_ATTEMPTS`/`collapse_summary_failures` 只在「本回合内」限流，跨回合没有上限；
2. **请求视图**：投影对重叠区间会逐枚追加 marker（`cursor` 只在 `start > cursor` 时才推进），于是同一段内容在请求里出现多枚 `[collapsed context]`；
3. **计量**：`collapse_savings` 把每份 span 的 savings 相加（`collapse_estimate_adjustment`），重复计数直接抬高「省下的 token」→ `projected_used_tokens` 被低估，ctx% 显示与 auto 压缩触发点（同源读取）都被拖后。

**建议**：staging 前过滤掉与已 staged 区间重叠的候选（或把候选区间与 `collapse_store` 做一次归并后再取）；savings 按区间去重求和。附一条守卫：连续 N 次边界调用后 `spans().len() == 1` 且摘要请求次数 == 1。

### AG-5（P2）staged span 只有「重建即清」，没有「位移即改」

span 是**消息下标**（`seq_range`），而 store 还有两条非重建型变更：

- `ensure_role_alternation`（`turn.rs:509-616`）在 `[user,user]` 间隙插入 assistant filler（并把边界内的插入计入 `new_sent`）——坐标整体右移 k；
- `prune_orphaned_tool_calls`（`context/mod.rs:213-261`）删除未发送的孤儿 `assistant_tool_calls`——坐标左移 k。

两者都不碰 `collapse_store`，于是投影会把 marker 插在错位区间上：既不 panic（下标仍小于 len），也不报错，只是**把不该塌缩的消息换成摘要、把该塌缩的正文留在请求里**。测试面完全空白（`test_spans_never_cross_recent_keep_region` 只在候选计算时做静态判断，不涉及 store 变更后的重映射）。与 AG-3 同根：坐标协议缺一个「谁负责在 store 变更时维护坐标」的单点。修 AG-3 的 helper 应同时覆盖这两条路径（插入/删除后整体平移或直接清空）。

### AG-6（P2）026 的「user 角色注入」在生产不可达，`result_message` 成为测试专用死面

026 已定决策：「结果以 **user 角色消息**注入主线并 cap 1000 tokens」（完成条件同款措辞）。实现里唯一的载体是：

```rust
// subagent/mod.rs:1689
pub fn result_message(capped: &str) -> ChatMessage {
    ChatMessage::text("user", format!("[subagent result] {capped}"))
}
```

全 workspace 消费者只有 `subagent/tests.rs`（`:14` 引入、`:1006`/`:1363` 两处断言）。真实注入面是 `TaskTool::run` 返回 `ToolOutput::ok(result)`（`tooling/mod.rs:2510`），再由 `turn.rs:1717-1719` 塑成 **`tool` 角色**的 tool_result 消息（带 call_id）。

也就是说：`test_result_message_user_role` 测的是一个不在链路上的 helper，合约文本与 wire 事实分叉。功能上 tool 角色注入与 CC/codex 的现行形态一致（更合理），所以这是**合约文本漂移 + 死公共 API**，不是行为缺陷；但既然 026 仍是 task 工具的现行合约，二者必须择一对齐（改 026 措辞，或删掉 `result_message` 并让注入面显式化）。另外注意 097/105/113/208/215 已把「1000 tokens 单一预算」改写为「报告 8000 / 载荷 1000 双预算」，026 的 cap 措辞也就一并过期了。

### AG-7（P3）去重键与 relay 游标用 `ts`，且注释仍写 `(subagent id, seq)`

`events.rs:156` 的注释自称「the dedup key rides the emit timestamp — stable across BOTH delivery faces」，但**stable ≠ unique**：同一 child 的任意两条记录只要 ts 相同就互相干扰（先到者插 key，后到者被 `remove` 判为重放而丢弃；随后真正的重放又因 key 已被删而被当新记录投递）。AG-2 的实证里已经出现同 ts 记录（`inner-b` 的 d1/d2 两份）被区别对待的情形。relay 的游标 `record.ts <= last_ts ⇒ continue`（`subagent/mod.rs:1110-1113`）同样以 ts 为序，同 ts 记录会被整批跳过（liveness 降级，正确性目前靠 harvest 兜住）。

同时两处注释与实现漂移：`subagent/mod.rs:1190`（`renumber_tail` 的说明）与 `:1337`（`next_seq` 的说明）都写「the parent loop's live dedup key rides the **（subagent id, seq)** pair」——213 修订把键换成 ts 后注释没跟上。这正好说明该键换过一次、语义没被重新论证。

**建议**：键改回**记录身份**（`renumber_tail` 后的 `(subagent_id, seq)` 或显式 `record_id`），并把注释统一；若坚持 ts，需要证明「一个 child 内 ts 唯一」（当前只有 SystemClock 的 ns 分辨率作保，注入时钟即失效）。

### AG-8（P3）陈旧 doc 注释挂在 `ctx_snapshot` 上

`agent/mod.rs:1026-1033` 描述的是「Replaces the text body of the LAST user message (contract 184 F6)：a prompt-form `user_prompt_submit` hook expanded the turn prompt…」——该函数在 `a0966bf`（184 原地修订：改为**追加**上下文而非替换）被删除，`MessageStore::replace_last_role_body` 也一并消失（全仓零引用），但注释留了下来，并因 C1 拆分（`f08c225`）继续贴在 `ctx_snapshot` 的文档上方。读代码的人会把两个语义混在一起。

**建议**：删除这 8 行；若要保留「184 F6 是注入不是替换」的历史，挂到 `HookVerdict::ContextInjected`（`hooks.rs:267` 的枚举定义处）更合适。

### AG-9（P3）`parent_envelope` 的时钟与 loop 注入时钟不同源

```rust
// agent/events.rs:370
pub fn parent_envelope(&self, seq: u64, kind: EventKind) -> Event {
    Event { seq, ts: session_clock().now(), turn_id: self.last_turn_id(), kind, origin: None }
}
```

`session_clock()`（`mod.rs:53`）每次新建一个 `SystemClock`，而 loop 自身的事件用 `self.clock`（可被 `with_clock` 注入）。生产里两者都是 SystemClock，所以没人发现；但：

1. `session_clock` 的文档宣称「stamps from the SAME clock the loop's own events use」——在注入固定时钟的会话里这是**错的**（`parent_envelope` 会给出墙钟时间，与同一回合的事件差出很远，破坏确定性回放/diff 断言的可比性）；
2. 调用面很广（`rpc.rs:574/756`、`run.rs:3382/3409/4341`、`interactive.rs:4047/4951` 等），任何依赖「同回合事件 ts 单调、同源」的消费面（211 run-log 排序、187 归因、213 展示）在注入时钟的测试/嵌入场景下会看到跳变。

**建议**：`parent_envelope` 改用 `self.clock.now()`（loop 已有该字段，改动一行），`session_clock()` 仅保留给真正无 loop 的装配面（或给它加「loop 外的 SystemClock」措辞）。

### AG-10（P3）惰性指令 / hook 附加上下文注入不过 033 清洗（当前可信，政策放宽即成注入面）

033 的边界面在编排层单点成立（`tools/orchestrator.rs:538/579` 对每个工具输出做 `sanitize_for_model_context`，MCP/ssh/工具实现各自也已过），但 agent 侧新增的两条**尾部注入通道**不过这一层：

- 172 惰性指令：`LazyTracker::reminder_message`（`shadow-instructions/src/lazy.rs:178`）直接 `path + 文件原文` 包 `<system-reminder>`，`read_lazy_doc` 只做大小/类型校验，不清洗不可见字符与结构标记；
- 184 F6：hook 的 stdout 原样进 `<system-reminder>`（`agent/hooks.rs:540-600`，body 由 `REMINDER_OPEN/CLOSE` 包裹）；
- 同族的 160 记忆召回 body（`core/memory/mod.rs:1200-1220`）走 `inject_memory_recall` 直接 push。

当前风险被两道信任门挡住：hook 的 `command` 是安全键（项目层被剥离，`config` `test_hooks_command_security_classified`）、惰性通道仅对受信项目开启（172 的「未受信项目零读零注入」绝对规则）。所以**这不是现行漏洞**，而是「政策一旦放宽（例如允许项目层 hook、或受信判定放宽）即成为注入面」的结构性缺口：注入体可以携带伪造的 `</system-reminder>`、不可见字符与假指令，且被模型当作系统级提示读取。080/159 的指令文件通道有同样的形态（设计上按可信内容对待），所以这一条需要的是**一次显式定夺**：要么把这三条通道也纳入 033 的单源清洗（只清不包裹），要么在合约里写明「operator/受信项目通道豁免清洗」并加守卫钉住信任分类。

### AG-11（P4）`ControlCommand` 零消费者

`agent/mod.rs:69-76` 定义 `Start/Inject/Cancel/Steer`，`lib.rs:24` 导出，全 workspace 无任何构造/匹配点（控制面由 `AgentLoop::inject/steer/cancel/reset` 方法实现）。002 的「控制面」决策已由方法面覆盖，枚举是纯文档面。建议要么接到 CLI 控制面（统一 start/inject/cancel/steer 入口），要么标注为「词汇表文档」并移出公共 API（093/118 的死面纪律）。

### AG-12（P4）标题输入是逆序文本

`conversation_tail_text`（`title.rs:34-58`）先把每条消息文本 `parts.reverse()` 再 `join(" ")`，得到**从新到旧**的拼接，再截断到 1000 字符。截断方向（保留最新）是对的，但送给模型的整段文本是倒序的（测试 `test_conversation_tail_keeps_the_tail_under_the_cap` 也钉了 `starts_with(newest)`）。192 只要求「tail-capped input」，没要求倒序；建议按时间正序拼接、从**头**截断以留住尾部（等价信息、可读性更好）。

## 通过的检查项

- **缓存前缀第一法则（005/039/062/190）**：`set_system_prompt` 首写冻结（`context/mod.rs:311-320`）、`toolset_changed_rebuild` 是唯一替换路径且同步丢 schema memo、schema 会话内只序列化一次、`prefix_fingerprint` 的五个 section 与 wire 前缀同源、`latches_hash` 只指纹旗标名、`conversation_tail_hash` O(1)。所有增量通道（172 惰性指令、174 todo 提醒、184 hook 上下文、204 LSP 诊断、160 召回、099 失败占位、112 交替修复）都是**尾部追加或显式重建**，没有一条改动已冻结前缀；`test_wire_prefix_stable_across_turns` / `test_request_body_matches_full_rebuild_across_phases`（对照全量重建逐字节相等）钉住了增量请求 memo（068/076）。
- **事件面单源**：`next_seq(events)` / `next_seq_at(count)` 是唯一 seq 分配（含子代理运行时，187-F20 修掉了 restart-at-1 与 len+1 两套序列的碰撞）；`emit_event` 是唯一发射锚（Vec + bus + mirror + hook 派发一次完成，无 hooks 时零开销旁路）；`hook_face_for` 对 `EventKind` 做穷尽 match（新增变体必须显式表态），并有 163 的双词汇表守卫。
- **取消/中断（048/153/197）**：`CancelFlag` 的 epoch-guarded reset（cancel 与 reset 竞争时新 cancel 胜）、`wait_cancelled` 20ms 轮询把静默期中断压到一个 tick 内、`CANCEL_UNWIND_GRACE` 120ms 让 park 的审批与 mid-join 调用以**真实结果**落地、`CompletionWitness` 抢救已完成调用、未完成调用回填 "interrupted by user" 保证 wire 上 assistant_tool_calls 永远有配对结果、对应测试组（`test_cancel_salvages_completed_tool_outcomes` 等 7 条）覆盖。
- **回合边界卫生（052/099/107/112）**：`prune_orphaned_tool_calls` + `ensure_role_alternation`（user/user 插 filler、assistant 串只 cull 未发送者）在每回合开头修 wire 合法性，且只在真的存在同角色对时才深拷贝（性能纪律）。
- **子代理边界与预算（148/187/188/208/209/215）**：`build_child_loop_with` 是唯一天花板构造路径（窗口 + 同参 compactor + 输出上限 + opt-in 整轮时钟，且有裸构造结构守卫）；失败也带记录集（`FailedWithRecords`）、排队超时合成 stop(ok:false)、`MIN_QUEUE_BUDGET` 修掉「紧超时→无超时」反转；记录面全保真、注入面双预算（报告 8000 / 载荷 1000，CJK 按 token 计量）、截断 marker 至多一枚；`child_may_spawn` 单源驱动注册表过滤 + fingerprint 材料 + runner 装配三面一致。
- **权限与 033 单源**：所有工具调用过编排层 gate（含子代理，经 `RestrictedGate` 只收紧不放松）；工具输出在 `orchestrator.rs:538/579` 单点清洗；`AskUserQuestion` 由工具定义属性 `main_agent_only` 结构性挡在子代理之外（不靠名字字面量）。
- **压缩面（027/102/104/114/115/117/173/178/179/198/199/200/201）**：熔断（连续失败上限 + 一次性可观测 notice + manual 不受熔断）、`Busy` 不算失败、只压 sent 前缀并 `restore_unsent`、`rebuild_head_len` 记录头边界而非词法猜测、`usage_anchor` 在每次重建/位移处显式丢弃或前移（181 修订，注释说明「为什么不能沿用」）、198 恢复链的臂序与一次性预算、200 的作用域门控（仅主循环）/不落盘守卫/一次 drain、201 的隔离审计常量与报告交叉校验。
- **代码纪律**：agent + subagent 生产段零 `unwrap()`/`todo!()`/`unimplemented!()`（仅 3 处 `expect("...lock")` 与 1 处可证 `unreachable!`）；`#[expect]`/`#[allow]` 全部带 reason；无 file 级 allow；`unsafe` 零出现；平台特例（killpg / named-pipe）在 `tools`/`ssh` 侧有门控（本轮未深查）。
- **测试面**：大量结构守卫以「生产文本扫描」形式钉死易漂移点（155 delta 形态、148 裸构造、093 死面不得复活、187 归因不覆写、201 共享面清单、200 TUI 零 diff、`collapsing` 面单源计数等），方向正确；`subagent/tests.rs` 对失败/中断/排队/嵌套/并发五族的覆盖相当扎实。

> 本报告的三条 P1 恰好都落在「守卫只扫生产文本、不驱动真装配」和「同族路径只给一条加了收尾」这两类盲区上：**AG-1 是测试用直连构造代替生产装配**，**AG-2/AG-3 是同一语义的多份拷贝里漏了一份**。

## 建议优先级

1. **AG-1**：影响面最大（四份合约、五个入口），修法是「base 改为父上下文显式副本 + 三处有意清空」，并把 ssh/web_search/file_history/lsp_edit/approval 的继承断言搬到**生产装配**路径的测试上。
2. **AG-2**：先修 relay 的 origin 覆写（一行判断），再把账本改成插入即判 + 按 spawn 清理；补一条「嵌套 + live 通道同时激活」的端到端唯一性守卫。
3. **AG-3 + AG-5**：抽一个「store 替换/位移的收尾」单点 helper（含坐标清理与平移），三份拷贝合并；投影函数加越界防御；补手动压缩的守卫测试。
4. **AG-4**：staging 去重（区间级），顺带修 savings 重复计数——这是每回合一次真实 API 请求的浪费，越早越省。
5. **AG-6 / AG-7**：合约文本与键语义各自定夺一次（026 注入角色 + 去重键），把两处过时注释一起清掉。
6. AG-8 ~ AG-12：文档与死面清理，可合并成一个小批次。

## 附：实证方法（可复现）

三组临时单测（跑完即删，`crates/shadow-core/src/agent/mod.rs` 与 `crates/shadow-core/src/subagent/tests.rs` 已核验 `git diff --exit-code` 与 HEAD 一致）：

1. `zz_repro_tmp::tmp_a_repeat_staging` / `tmp_b_stale_span_drops_content` / `tmp_c_stale_span_panics`（agent 侧）——分别复现 AG-4、AG-3 的静默丢内容与 panic；构造方式：`AgentLoop::new(...).with_collapse_enabled()` + `set_collapse_config(None, Some(1))` + 手工 seed 四条完整工具回合。
2. `zz_repro_tmp::tmp_live_forward_attribution`（subagent 侧）——runtime 级：provider 脚本化为「子代理发 task → 孙代理先流一段再停顿 → 子代理收尾」，`TaskRunner::new(runtime).take_live_receiver()` 收通道，按 `agent/events.rs` 的账本语义模型化父循环去重，观察重复与误归因。
3. `zz_repro_live::tmp_parent_sees_child_records_once`（agent 侧，走生产装配 `wire_runtime_capabilities_tuned`）——父循环 `run_turn()` 返回的事件向量里数同一 child 记录的出现次数，得到 `TurnStarted` 2 次 / `TextDelta` 1 次。
