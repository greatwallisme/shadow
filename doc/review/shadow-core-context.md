# 审核报告：shadow-core / context 面（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码 + 旧 finding 逐条复核 + 跨 crate 调用点核对；未跑 cargo） |
| 规模 | 全文件 979 行（生产 + 文档 1–582；内联测试 583–979） |
| 参照合约 | 005（主合约）+ 039/044/051/062/064/068/104/112/144/190/020/200 |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未审 `agent`·`compaction`·`diagnostics` 本体（只核对其与 context 面的接口与数据来源）；未审 005 之外的合约实现体 |

## 0. 结论摘要

旧报告（2026-09-23）的 9 条 finding（CTX-1 ~ CTX-9）在本轮**逐条复核后全部确认已修复**，无一条仍存在或部分残留；期间 478f243、d0b9d02 两轮清偿与 005/064/144/190 的合约修订已把判定、修法、文档、守卫四面同步到位。主干纪律依旧正确：`system_prompt` 首写冻结、`current_date` 构造期钉死、schema 按字节比对缓存、`Latch` 两形态共享同一 `values_hash` 节、`MessageStore` 的 `sent_count` 边界无旁路（全仓生产侧 `\.content =`／`\.tool_calls =` 写入点仅剩 `context/mod.rs` 内部三处）、prune 的 partial-backfill 臂已与 064 resume 语义对齐且带 `assert_wellformed` 守卫。

本轮**未发现 P1/P2 新缺陷**；新增 9 条低危项（1×P3 + 8×P4），集中在「合约-实现/文档漂移」与「健壮性/性能/测试强度」：最值得处理的是 **CTX-10**——`current_date` 被合约与三处调用点文档称作「wire 前缀/指纹面」，但真实 `PrefixFingerprint` 与 wire 请求均不含它，唯一消费者 `wire_prefix` 生产零调用；其次是 **CTX-11**（prune 每轮全量扫描 sent 前缀的浪费）与 **CTX-12**（prune 缺 064 那样的路径内配对不变量断言）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| CTX-1~9 | — | 旧 finding 全部已修复（逐条见 §1） | — |
| CTX-10 | **P3** | `current_date` 被文档/合约称为「wire 前缀/指纹面」，但 wire 请求与 `PrefixFingerprint` 都不含它，唯一消费者 `wire_prefix` 生产零调用 | `context/mod.rs:490,520,525`；`agent/turn.rs:3041,3047`；`specs/shadow-005:30-32`、`specs/shadow-051:30-32` |
| CTX-11 | P4 | `prune_orphaned_tool_calls` 每轮从 index 0 扫全 store，而孤儿只可能在 `index >= sent_count` 出现——长会话每轮白扫 sent 前缀 | `context/mod.rs:340,366` |
| CTX-12 | P4 | 064 的 `reconstruct_messages` 有路径内配对不变量 `debug_assert`，而语义等价的 prune 没有——未来形状违反只能靠下一轮评审发现 | `context/mod.rs:330-408`；`run.rs:881` |
| CTX-13 | P4 | `ContextManager::latch`/`latch_override` 接受空键写入（脏门闩），校验只在上层 `AgentLoop::set_latch` | `context/mod.rs:148,161`；`agent/mod.rs:1138-1143` |
| CTX-14 | P4（待核实） | prune/try_mutate 清 `tool_calls` 却保留 `reasoning_content`，deepseek 适配器会逐字重放该字段到无 tool_calls 的纯文本 assistant | `context/mod.rs:295-299,375-381`；`agent/turn.rs:1046-1053` |
| CTX-15 | P4 | `RESERVED_FOR_SUMMARY` 文档称「预留」，实际是上限帽（真预留 = `min(max_output, RESERVED_FOR_SUMMARY)`） | `context/mod.rs:16-17,27,54-62` |
| CTX-16 | P4 | `assert_wellformed` 只证前向（公告→覆盖），未证文档承诺的逆向（无 tool 消息失去承载）；190 文档守卫按 `. ` 切句可漏 `.\n` | `context/mod.rs:804-827,323-324`；`invariant_guards.rs:2052-2062` |
| CTX-17 | P4 | 多处 rustdoc 把「消息不可变 / 悬挂 tool_call 清理」归给 `contract 052`，而现行 `shadow-052` 是权限合约 | `context/mod.rs:180,298,375,518,564`；`specs/shadow-052-m1r5-permission-security.spec.md` |
| CTX-18 | P4 | 测试名与死面绑定造成阅读陷阱：context 的 `test_wire_prefix_bytes_stable_across_turns`/`test_toolset_change_rebuilds_prefix` 仍测死 helper，且与 005 改绑后的新过滤器近名 | `context/mod.rs:597,622`；`agent/mod.rs:6314` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| CTX-1 | prune 部分回填留下无承载 `tool` 消息，与 064 分叉 | **已修复** | `context/mod.rs:395-406` 新增 partial-backfill 改写臂（保留已回填子集 + 保正文）；守卫 `test_prune_partial_backfill_keeps_wellformed` :829 + `assert_wellformed` :804；005 新场景「部分回填孤儿修剪保持 wire 合法」 |
| CTX-2 | 模块头/`Latch::reset` 文档写「/clear 或 /compact」与 190 相反 | **已修复** | 模块头 `:4-6`、`Latch::reset` `:192-198` 改为「/clear 重置、/compact 保留」；`doc/prd.md:153,528` 同源收口；文本守卫 `test_latch_reset_docs_match_contract` `invariant_guards.rs:2045` |
| CTX-3 | 005 critical 场景绑在零生产的 `wire_prefix` 上 | **已修复** | 005 改绑 `test_wire_requests_prefix_bytes_stable_across_turns`（`agent/mod.rs:6101`，CapturingProvider 逐轮断 system+tools 字节）+ `test_toolset_change_rebuilds_request_schema`（:6145）；`wire_prefix` doc 降级为 introspection（`context/mod.rs:513-519`） |
| CTX-4 | 小窗口静默给出 `threshold = 0`，每轮压缩 | **已修复** | `reserve_for_summary` :27 改 `min(max_output, 20k)`；`minimum_supported_window` :80 + `ensure_supported_window` :93；四 CLI 模式共同漏斗 `run::apply_session_limits` `run.rs:1696`（serve/rpc/run/interactive 全接）；SDK `harness.rs:140`；config 仅收正整数（`shadow-config/src/lib.rs:1446`） |
| CTX-5 | `if index < sent_count { sent_count -= 1 }` 不可达 | **已修复** | 死分支已删（`grep 'sent_count -='` 零命中）；`:374-378` 注释说明「removals only sit at or above the sent boundary」 |
| CTX-6 | `mark_prefix_sent` 文档称「freezes the first count」但实现单调钳制 | **已修复** | `:244-255` 文档改为 Monotonic 语义 + `:256` `debug_assert!` 钉死缩小不合法 |
| CTX-7 | `values_hash` 用 `unwrap_or_default()` 静默降级为空集哈希 | **已修复** | `:186` 改 `expect("latch table serializes")`（响亮失败，保住可归因性） |
| CTX-8 | schema 双层缓存职责文档不清（manager 不承担序列化） | **已修复** | `:495-500` 文档明写「serialization happens once per session in `AgentLoop::schema_memo`… this layer never serializes, it only compares bytes」 |
| CTX-9 | `Latch` 结构体 doc 破功 / `revision` 单调承诺越界 | **已修复** | `Latch` doc `:138-143` 明写 lock（首写锁定）与 set（覆盖写）两形态；`revision` 字段 doc `:217-222` 与 `:264-269` 限定为「per-store 实例、跨实例不单调」 |

**旧 finding 仍存在：0 条。** 另：旧报告「邻接发现」（`ctx_snapshot` 前的孤儿 rustdoc）已消失，`agent/mod.rs:1286` 现为干净的 `pub fn ctx_snapshot`。

## 2. 本轮新发现

### CTX-10（P3）`current_date` 的「wire 前缀/指纹面」定位与实现不符

- **位置**：`context/mod.rs:489-492`（accessor）、`:513-529`（`wire_prefix`，`:525` 拼日期）；`agent/turn.rs:3038-3056`。
- **分析**：`prefix_fingerprint` 的注释写「built from the same ContextManager prefix the request serializes (**system prompt + current date + tool schema**)」（`turn.rs:3041`），但实现五节为 `system_prompt / tool_schema / model / latches / conversation`（`turn.rs:3047-3056`），**不含 current_date**；`wire_prefix` 虽拼了日期却无任何生产调用者（`invariant_guards.rs:211` 登记为 introspection accessor）。同时 `prompt/mod.rs:146`、`prompt/environment.rs:207`、`agent/mod.rs:333` 三处文档都称 `ContextManager::current_date` 是「the separate UTC wire-prefix face」，`specs/shadow-005:30-32` 与 `specs/shadow-051:30-32` 亦如此叙述。事实上 wire 请求不含该日期（005:60-61 自己已写「current_date 不进 wire」），指纹也不含——同一份 005 内部即存在措辞张力。
- **影响**：无运行时错误（日期会话内恒定，进不进指纹都不改变变更检测），但「wire 前缀面」是一个空指的架构标签，会把维护者引向错误的单源判断。
- **建议**：把 `turn.rs:3041` 与三处调用点文档的「wire-prefix face」改为「session-frozen UTC date（introspection/prompt 语义）」，并在 005/051 标注 `PrefixFingerprint` 实际五节清单；若确需该日期进入指纹，则在 `prefix_fingerprint` 显式补一节并记档。

### CTX-11（P4）prune 每轮全量扫描：可提前到 sent 边界

- **位置**：`context/mod.rs:330-408`（`:340` while、`:357` 内层 tool 段扫描、`:366` `is_orphan`）。
- **分析**：`while index < self.messages.len()` 从 0 起扫全 store，但 `is_orphan` 的首项就是 `index >= self.sent_count`（`:366`），sent 前缀在结构上不可能成为孤儿。长会话下 sent 前缀可达数千条，每轮（`agent/turn.rs:285` 起手调用）都做一次无谓的 `call_ids` 克隆与「向前找连续 tool 段」扫描。
- **建议**：循环起点改 `index = self.sent_count`（`removed` 的原始下标换算 `index + removed.len()` 从 sent 起仍成立，因为删除也只在 sent 以上发生），把每轮成本从 O(store) 降到 O(unsent 尾巴)。

### CTX-12（P4）prune 缺路径内配对不变量断言

- **位置**：`context/mod.rs:330-408`；对照 `shadow-cli/src/run.rs:881`（`reconstruct_messages` 的 `debug_assert!(well_formed_tool_pairs(...))`）。
- **分析**：064 已在 resume 重建路径内建类级 `debug_assert`（`run.rs:881`），而语义同源、同样「为任意事件尾产出 wire 合法 store」的 prune 只靠单测 `assert_wellformed`（`:804`，仅测试可见）。形状若在未来生产路径变化，prune 侧要等下一轮评审才暴露。
- **建议**：prune 收尾处补一条 debug-only 断言（announcement 的非空 `tool_calls` 均被其后连续 `tool` 段覆盖），与 064 措辞同款。

### CTX-13（P4）空键门闩只在 AgentLoop 层被拒

- **位置**：`context/mod.rs:148`（`lock`）、`:161`（`set`）；上层 `agent/mod.rs:1138-1143`。
- **分析**：062 场景「空键门闩写入被拒绝」由 `AgentLoop::set_latch` 实现（`EmptyLatchKey`），但 `ContextManager` 的公开 `latch`/`latch_override` 对空键照收，会在 `values_hash` 里写入一个不可寻址的脏键。当前生产无直接调用 `ContextManager::latch` 的旁路，属 API 陷阱。
- **建议**：在 `Latch::lock`/`set` 或 `ContextManager::latch*` 处同样拒绝空键（返回 Result 或忽略），把不变量下沉到 holder 层。

### CTX-14（P4，待核实）清 `tool_calls` 后残留 `reasoning_content`

- **位置**：`context/mod.rs:295-299`（`try_mutate`）、`:375-381`（prune 有正文臂）；`agent/turn.rs:1049-1053`（reasoning 仅在 tool-call 公告上挂载）。
- **分析**：`reasoning_content` 只在 tool-call 公告上挂载（`turn.rs:1051-1053`，受 `capability().reasoning_replay` 门控）；prune/try_mutate 清掉 `tool_calls` 后该字段仍留在纯文本 assistant 上，而 deepseek 适配器对 `Some(reasoning_content)` 逐字转发（`deepseek/mod.rs:511-545`；`capability.rs:126-131` 注明「tool-call rounds MUST replay」）。该残留是否被 deepseek 端点接受（或是否违反其 thinking-mode 契约）**无法从静态代码确认，标待核实**。
- **建议**：若确认端点不容，则清 `tool_calls` 时一并在非 tool-call 消息上清 `reasoning_content`（`try_mutate` 与 prune 两处同步），并补守卫；否则补注释说明「残留无害」。

### CTX-15（P4）`RESERVED_FOR_SUMMARY` 文档语义偏旧

- **位置**：`context/mod.rs:16-17`（常量 doc）对照 `:27`（`min(max_output, RESERVED_FOR_SUMMARY)`）与 `:53-62`、`:72-84`。
- **分析**：常量 doc 写「Context reserved for the compaction summary」，144 修订后它实际是**帽值**，真预留随 resolved 输出上限缩放。文档没跟上，容易让人误以为小输出模型也预留 20k。
- **建议**：改为「upper cap on the summary reserve; actual reserve = min(max_output, this)」。

### CTX-16（P4）不变量断言/守卫的强度缺口

- **位置**：`context/mod.rs:804-827`（`assert_wellformed`）、`:323-324`（doc 承诺「no `tool` message ever loses its assistant carrier」）；`invariant_guards.rs:2052-2062`。
- **分析**：(a) `assert_wellformed` 只证前向（每个非空 `tool_calls` 公告被覆盖），不证文档承诺的逆向（每条 `tool` 消息都有承载），孤立 `tool` 消息仍能通过；(b) 190 的门闩文本守卫按 `source.split(". ")` 切句，未覆盖以 `.\n` 结尾或中文句号的句子，理论上可让「坏句 + 邻句含 retain」被误豁免（false negative），也会把「reset happens otherwise than on /compact」类正确句误报（false positive）。
- **建议**：`assert_wellformed` 增逆向断言；守卫改按行/按句子终结符（`.`、`.`+换行、`。`）切分，或直接锚定「/compact 与 reset 同现且无 retain/保留」的正则。

### CTX-17（P4）悬挂 tool_call / 不可变语义的合约引用号漂移

- **位置**：`context/mod.rs:180,298,375,518,564`（生产 rustdoc/注释 5 处，另有测试 2 处 `:686,712`）。
- **分析**：这些位置把「已发送 assistant 消息不可变」「无匹配 tool 消息的悬挂 tool_calls 清理」「LatchFlipped 归因」引用为 `contract 052`，但现行 `specs/shadow-052-m1r5-permission-security.spec.md` 全文零处提及 tool/assistant/immutable——这些语义实际归 `005`/`044`/`054`（`shadow-054-m1r5-core-loop.spec.md:23-26` 正是「清 tool_calls」决策）。属历史编号滑移的残留。
- **建议**：把这 7 处 `052` 引用更正为 `005`/`044`/`054`（或直接去号，改用场景名锚点）。注：本仓 `shadow-tui`/`shadow-execpolicy` 亦有同型 `052` 混引，疑为全仓系统性滑移，建议单独一次引用归真扫描。

### CTX-18（P4）死面测试名与 005 改绑后的新过滤器近名，构成阅读陷阱

- **位置**：`context/mod.rs:597`（`test_wire_prefix_bytes_stable_across_turns`）、`:622`（`test_toolset_change_rebuilds_prefix`）；改绑后的 `agent/mod.rs:6101,6145`；`agent/mod.rs:6314`（`test_agent_loop_uses_context_manager_wire_prefix`）。
- **分析**：005 的 critical 过滤器现为 `test_wire_requests_prefix_bytes_stable_across_turns`，与 context 里仍在测死 helper 的 `test_wire_prefix_bytes_stable_across_turns` 只差一个词；039 的结构守卫名仍叫 `...uses_context_manager_wire_prefix`，但已不再检查 `wire_prefix`（无生产调用）。后来者极易把两处混为同一证据面。
- **建议**：把 context 侧两条改名为显式 introspection 名（如 `test_introspection_wire_prefix_*`），或迁入单独 `#[cfg(test)]` 说明块；039 守卫名与注释同步去「wire_prefix」措辞。

## 3. 性能优化建议（上下文裁剪、clone、前缀指纹、token 计量）

1. **prune 扫描起点下沉到 `sent_count`**（见 CTX-11）：每轮省掉对已冻结前缀的整段扫描与 id 克隆。
2. **prune 内层 id 匹配去重**：`call_ids.contains` / `backfilled_ids.contains` 为 O(n·m) 字符串比较；单条公告的调用数极小，暂可接受，但若未来单轮批量放大，可换 `HashSet<&str>` 一次性建表（注意保持「DISTINCT 计数」语义，`:363-365`）。
3. **`schema_bytes()` 的 memo 已是正确形态**（`turn.rs:2996-3006`，miss 才 `registry.schema_json()`），`ContextManager::tool_schema` 只做字节比对；两层均无需再改。建议保留 `tool_schema` 返回 `Vec<u8>` 的现状（调用频次为每会话一次）。
4. **`prefix_fingerprint` 的 `conversation_tail_hash` 只哈希尾消息**（`turn.rs:3058` 起），O(last message)，无需全量重哈希——已是最优形态。
5. **`Latch::values_hash` 每轮 JSON 序列化小 map**：可忽略；若追求极致，可改手工稳定编码（BTreeMap 序 `k\0v\0…`）省一次 serde 分配，但收益微小，不建议本轮动。
6. **token 计量**：本面 `ContextBudget` 只做阈值算术，真实 token 估算在 `agent` 侧；无重复计量点，未发现可优化项。

## 4. 易用性优化建议

1. `ContextManager::latch`/`latch_override` 的空键校验下沉（CTX-13），避免 embedder 经低层 API 制造脏指纹。
2. `wire_prefix` 生产零调用，039 只禁「删除」不禁「降可见性」：建议加 `#[doc(hidden)]` 并在 doc 首行点明「introspection, NOT wire bytes」，降低误用概率。
3. `mark_prefix_sent` 的缩小在 release 静默 no-op（仅 debug `debug_assert`）：可考虑返回 `bool`/`Result` 让调用方显式处理，或保留现状但在 rustdoc 顶部以粗体标注「monotonic」。
4. `ensure_supported_window` 接受 `floor + 1`（threshold = 1，实际每轮压缩）：可在接近下限时给启动告警，提示「窗口仅比硬下限高 N tokens」。
5. `AgentLoop::with_context_window`/`with_max_output_tokens` 会整体替换 `ContextManager`（丢 prompt/latch/date，`:885-895`），目前只靠 rustdoc 的「call BEFORE seeding」约束：SDK 侧已有 `# Panics` 说明（`harness.rs`），可考虑再加一条「已 seed 后调用」的 debug 断言。

## 5. 稳定性优化建议

1. prune 补路径内配对不变量 `debug_assert`（CTX-12），与 064 的 `run.rs:881` 同款，把类级保证从测试提升到构造。
2. `assert_wellformed` 补逆向断言（CTX-16a），使 005 文档承诺的「无无承载 tool 消息」可被机械化验证。
3. `current_date` 的定位漂移收口（CTX-10），消除「空指的 wire 面」造成的单源误判。
4. 190 文本守卫的分句鲁棒性（CTX-16b）：避免未来因 `.\n`/中文句号漏检或误报而诱发「为过守卫改措辞」的反向耦合。
5. `reasoning_content` 残留（CTX-14）落实为「确认无害→补注」或「清理→补守卫」，避免静默语义随 provider 契约变化而漂移。

## 6. 通过的检查项

- **缓存前缀稳定（红线）**：`set_system_prompt` 首写冻结（`:461-469`）；`rebuild_system_prompt` 仅经 `toolset_changed_rebuild`（`agent/mod.rs:1269-1272`，同时清 `schema_memo`）；schema 按字节比对缓存（`:501-511`）；`current_date` 构造期钉死（`:449-459`、`:490`）；`Latch` 表序为 `BTreeMap`（`:141`）故 `values_hash` 确定。
- **门闩纪律**：`lock`（首写锁定 `:148`）与 `set`（覆盖写 `:161`）共享同一 values 表与同一指纹节；`reset_latches`（`:558`）文档与 190 一致；生产重置点在 `end_session_compact(true)`（`compaction.rs:216-220`），`/compact` 走 `false` 刻意保留。
- **单源**：schema 序列化单源 `AgentLoop::schema_memo`（`turn.rs:2996-3006`），`ContextManager` 只比对字节；系统提示单源 `compose_system_prompt`（prompt 面）；`fnv1a` 单源 `shadow_protocol`（`turn.rs:3054-3056`）；`prune` 的坐标上报经 `shift_after_removals`（`collapse.rs:121`）单点维护。
- **消息不可变边界**：全仓生产侧 `.content =` / `.tool_calls =` 写入点仅剩 `context/mod.rs` 的 `try_mutate`（`:295,299`）与 `prune`（`:379,398`），后者均以 `index >= sent_count` 为前置，sent 前缀无旁路可改。
- **`unwrap()`/`todo!()`/`unimplemented!()`**：`context/mod.rs` 零命中；所有锁取用为带 reason 的 `.expect(...)`（`:149,164,173,183,186,196,465,476,484,502`）。
- **lint 放宽**：`context/mod.rs` 无任何 `#![allow]` / `#![expect]` / file 级放宽；无 `unsafe`。
- **旧 finding**：CTX-1~CTX-9 逐条复核均已在生产代码、测试、合约三面同步修复（见 §1）。

## 7. 建议优先级

1. **CTX-10（P3）**：`current_date` 的 wire/指纹定位归真——唯一触及合约措辞的项，先改文档与 005/051 表述。
2. **CTX-11（P4，性能）**：prune 扫描起点下沉 `sent_count`——低风险、长会话收益明确。
3. **CTX-12（P4，稳定性）**：prune 补路径内配对不变量 `debug_assert`。
4. **CTX-17（P4，卫生）**：7 处 `contract 052` 引用归真（可并入一次全仓引用扫描）。
5. **CTX-14（P4，待核实）**：先核实 deepseek 对残留 `reasoning_content` 的接受度，再决定清理或补注。
6. **CTX-13 / CTX-15 / CTX-16 / CTX-18**：空键下沉、常量 doc、断言/守卫强度、测试改名，可打包为一次低成本卫生批。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：005 的 system prompt 冻结、工具 schema 一次序列化、消息不可变、门闩、预算、日期固定六条已定决策**均已落地且与合约一致**；差距不在主干功能，而在「文档-实现漂移」（`current_date` 的「wire-prefix face」架构标签、`RESERVED_FOR_SUMMARY` 常量 doc、`contract 052` 引用号、死面测试名）与 prune 的两处工程强度缺口（扫描起点、路径内配对不变量）。

### 8.1 逐条差距表

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据（file:line） |
| --- | --- | --- | --- | --- |
| `specs/shadow-005-cache-discipline.spec.md:21` | `system_prompt` 仅构建一次，只在工具集变化时重建 | 已实现：首写冻结 + 唯一替换路径 `toolset_changed_rebuild`（同步清 schema memo） | 一致 | `context/mod.rs:461-469`；`agent/mod.rs:1269-1272` |
| `specs/shadow-005-cache-discipline.spec.md:22` | 工具 schema 会话内序列化一次并缓存，JSON key 顺序固定 | 已实现：`AgentLoop::schema_memo` 单源序列化 + `ContextManager::tool_schema` 字节比对 | 一致 | `context/mod.rs:489-511`；`agent/turn.rs:2996-3006` |
| `specs/shadow-005-cache-discipline.spec.md:23` | 消息不可变：发送后禁改已存 assistant，UI 回填一律克隆 | 已实现（生产写入点仅 `context/mod.rs` 内部三处且以 `index >= sent_count` 为前置） | 一致 | `context/mod.rs:295-299,375-381,379,398` |
| `specs/shadow-005-cache-discipline.spec.md:23-29`（门闩） | 会话内影响请求字节的旗标首次锁定；`/clear` 重置、`/compact` 保留 | 已实现；**空键拒绝只落上层 `AgentLoop::set_latch`，holder 层 `Latch::lock`/`set` 对空键照收** | 一致；偏离（不变量未下沉到 holder） | `context/mod.rs:148,161`；`agent/mod.rs:1138-1143`；`specs/shadow-062...spec.md:96-100` |
| `specs/shadow-005-cache-discipline.spec.md:24-27` | `effectiveWindow = resolvedWindow - min(max_output,20k)`；`threshold = effectiveWindow - 13k` | 已实现 | 一致 | `context/mod.rs:16-70,72-84` |
| `specs/shadow-005-cache-discipline.spec.md:30-32` | 当前日期会话内固定，`currentDate` 不随轮次漂移 | 已实现（构造期钉死）；但 005 把 `current_date` 描述为「wire 前缀/指纹面」与实际不符 | 一致；文档未回改（见 CTX-10） | `context/mod.rs:449-459,490`；`specs/shadow-005...spec.md:30-32` |
| `agent/turn.rs:3041`（`prefix_fingerprint` 注释） | 注释称指纹含「system prompt + current date + tool schema」 | 实现五节为 `system_prompt/tool_schema/model/latches/conversation`，不含日期；`wire_prefix` 生产零调用 | 文档未回改 / 偏离 | `agent/turn.rs:3041,3047-3056`；`context/mod.rs:513-529`；`invariant_guards.rs:211` |
| `context/mod.rs:16-17`（常量 doc） | `RESERVED_FOR_SUMMARY` doc 称「reserved for the compaction summary」 | 实为**上限帽**，真预留 = `min(max_output, 该值)`；doc 未跟上 144 修订 | 文档未回改 | `context/mod.rs:16-17` vs `:27,53-62` |
| `context/mod.rs:180,298,375,518,564`（rustdoc） | 悬挂 tool_call/不可变/LatchFlipped 语义引用 `contract 052` | 现行 `shadow-052` 是权限合约，语义实归 005/044/054 | 文档未回改 | `context/mod.rs:180,298,375,518,564`；`specs/shadow-052-m1r5-permission-security.spec.md` |
| `context/mod.rs:330-408` vs `shadow-cli/src/run.rs:881`（064 同源） | 语义等价的 prune 应有路径内配对不变量断言 | prune 仅测试可见 `assert_wellformed`，无生产路径 `debug_assert` | 部分实现 | `context/mod.rs:330-408,804-827`；`shadow-cli/src/run.rs:881` |
| `context/mod.rs:340,366`（prune 性能） | 孤儿只可能在 `index >= sent_count` 出现 | 每轮从 index 0 扫全 store | 部分实现 / 性能缺口 | `context/mod.rs:340,366` |
| `context/mod.rs:323-324`（doc 承诺） | 「no `tool` message ever loses its assistant carrier」 | `assert_wellformed` 只证前向，逆向无断言 | 部分实现 | `context/mod.rs:804-827,323-324` |
| `context/mod.rs:295-299,375-381`（CTX-14） | 清 `tool_calls` 后消息面自洽 | `reasoning_content` 残留于无 tool_calls 的纯文本 assistant；deepseek 逐字重放 | 待核实 | `context/mod.rs:295-299,375-381`；`agent/turn.rs:1046-1053` |
| `context/mod.rs:597,622`（死面测试名） | 005 改绑后证据面应唯一可辨 | 两条旧测试名仍绑死 `wire_prefix`，与 005 新过滤器近名 | 文档未回改（卫生） | `context/mod.rs:597,622`；`agent/mod.rs:6101,6145` |

### 8.2 明确 deferred / excluded（非差距）

| 项 | 出处 | 说明 |
| --- | --- | --- |
| prune 内层 id 匹配去重（O(n·m)） | 本报告 §3 第 2 条 | 单条公告调用数极小，暂可接受；非合约要求 |
| `Latch::values_hash` 手工稳定编码 | 本报告 §3 第 5 条 | 收益微小，明确不做 |
| `wire_prefix` 保留为 introspection | `agent/mod.rs:6314` 同源 | 005 只禁删除不禁降可见性；非缺口 |
| `/compact` 保留门闩 | `specs/shadow-005...spec.md:23-29` | 刻意设计（effort 跨压缩续存），非差距 |
| `current_date` 的 UTC 语义 | `specs/shadow-005...spec.md:30-32` | wire 面保持 UTC、提示词面另有本地日历日（158），两源分离定案 |
