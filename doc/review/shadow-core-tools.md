# 审核报告：shadow-core / tools 面（`src/tools/`）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态逐行审查（`tools/mod.rs` 生产 1–1274 + 测试 1275–1723；`orchestrator.rs` 生产 1–655 + 测试 656–1965；`ask.rs` 生产 1–465 + 测试 466–1154；`park.rs` 全 254；`skillgate.rs` 全 393）＋ 合约比对（006/067/077/164/186/189/197/206/208/217/219，及跨面 005/032/033/043/052/068/153/169）＋ 定点实证（`/tmp` 外部探针工程以 path 依赖调用 `shadow-core` 公开 API 复现，跑完即删；仓库内未写入任何代码）＋ 模块测试实跑 |
| 审核范围 | `crates/shadow-core/src/tools/`：`mod.rs`（registry / `ToolDefinition` / `ToolContext` / gate 与 hook trait / 预算物化）、`orchestrator.rs`（四层编排：路由、并发准入、超时、单结果与聚合预算、witness、start sink）、`ask.rs`（`AskUserQuestionTool` + `ParkQuestionGate`）、`park.rs`（单槽 park 纪律）、`skillgate.rs`（217 激活边界）。跨面只核对与本面的接口：`agent/turn.rs`（调用构造、激活检测、中断救援、`emit_outcome_*`）、`agent/mod.rs`（`schema_memo`/`toolset_changed_rebuild`）、`subagent/mod.rs`（子注册表构建）、`tooling/*`（工具实现如何消费 `ToolContext`）、`shadow-lua`/`shadow-mcp`（扩展注册面） |
| 参照合约 | 006（工具系统，本面主合约）+ 067（interrupt 语义）+ 197（中断及时性与 witness 救援）+ 219（`tool_call_started` 与 `duration_ms`）+ 217（`allowed-tools` 强制）+ 189（`AskUserQuestion`）+ 164/077（扩展注册与同名校验）+ 186（注册表内部可变性）+ 206（`is_builtin` 边界）+ 208（`self_bounded`）+ 043/068（预算与 spill 计量）+ 153/169（审批 park）+ 032/033 |
| 测试基线 | `cargo test -p shadow-core --lib 'tools::'` → **68 passed / 0 failed**（0.67s）。本报告所有结论均在绿基线上成立 |
| 未做 | 未跑全量 `cargo test --workspace` / `clippy` / `agent-spec lifecycle`（本面未改代码，无 lifecycle 义务）；未审 `tooling/` 工具实现本体（另有报告 `doc/review/shadow-core-tooling.md`）与 `agent` 主循环本体（仅核对接缝）；TS-5 的两锁原子性为静态推断，无法从 crate 外构造竞态实证（字段私有，无注入面），如实标注 |

**严重度定义**：P1 = 合约违反 / 崩溃 / 持久化数据错误，且已在生产装配路径上可达；P2 = 明确缺陷（行为错误、合约违背或内存/安全面缺口），有实证或强代码依据；P3 = 健壮性 / 合约-实现漂移 / 能力声明失真；P4 = 卫生 / 一致性 / 待定夺。

## 结论

工具编排面的**主干是扎实的**：注册序字节稳定（`IndexMap` 插入序 + 覆盖不改变位置）、四层编排的分段/串行屏障/`original_order` 回填三者自洽；工具体内的 panic 被 `JoinSet` 隔离并回填（043）；单结果 spill 以字符数判定、文件名净化只留 `[A-Za-z0-9_-]`（043 路径逃逸面关闭）、且每份写入带全局序号（052 双调用不撞名）；聚合预算用「物化时捕获的字符数」计量 spilled 结果（068 零磁盘回读，并有结构守卫）；033 清洗 choke point 在 Ok/Err 两臂都过、且靠 `shadow-sanitize` 的 fixpoint 守卫保证不叠 marker；超时/豁免/部分属性全部经 `ToolDefinition` 声明位读取（零工具名字面量特判，`outer_timeout_arg`/`parks_on_operator`/`self_bounded`/`main_agent_only` 各有一个消费点）；`park.rs` 的单槽纪律（stale replace 拒绝、resolver 掉落拒绝、id 不匹配不扰动在途 park、`resolve_id_with` 在锁内组装）干净；`skillgate.rs` 的激活判定与白名单语义与 217 逐条对得上（未激活不收窄、空白名单不收窄、模式条目自废、子代理上下文结构性不继承、resume 清零）。**未发现 P1**：正常路径无可达 panic、无持久化损坏、无缓存前缀稳定性风险。

问题集中在**一处预算缺口**与**若干合约-实现漂移/卫生项**：

1. **中断救援面（197 witness）完全不过预算**（TS-1）：witness 在结果 resolve 的那一刻克隆的是**降级前**的 outcome（`witness_push` 在 `apply_aggregate_budget` 之前），而救援回填路径（`interrupted_outcomes`）不做任何预算。实证：默认限额（单结果 50 000 / 聚合 200 000）下，20 个各 45 000 字符的调用批返回态合计 180 576 字符（合规），**witness 却持 900 000 字符**——中断即把约 4.5 倍聚合帽、2.25 倍绝对上限（100 K tokens）的文本直接注入模型，触犯 006「禁止做：不把超过绝对上限的结果直接注入模型」。
2. **`register_extension` 硬编码 `ExtensionTier::Mcp`，且不参与层序仲裁**（TS-2）：该通道自称「lua / MCP / future plugin sources」的通用扩展入口，却把一切登记在册的名字标成 MCP（最高权威、永不被替换）。实证：经它注册的名字随后被 project 层脚本接管时返回 `RefusedByTier("an MCP server tool")`——诊断点名了错误的层级；同时 Mcp 对 LuaProject 的方向只能靠「谁先注册」，与 164「由 DATA 而非调用顺序裁决」的决策相悖。
3. **合约 006 的文本与实现漂移两处**（TS-3）：内建清单列 10 个名字却自称「既有十一工具」，且漏 `ssh`（121）与 `AskUserQuestion`（189）——两者实际注册在第 9 与第 12 位；场景「取消超时中止」写「`interruptBehavior` 为 `block` 时超时触发即中止」，与 067 的定案及实现/测试（`Cancel` 才超时）相反。

其余为枚举文档自相矛盾（TS-4）、双表写入非原子与注释失真（TS-5）、公开 API 前置条件无文档且越界即 panic（TS-6）、以及四处测试/装配卫生项（TS-7～TS-10）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| TS-1 | **P2** | 中断救援不走预算：witness 存的是降级前 outcome，`interrupted_outcomes` 不过 `apply_aggregate_budget`，中断可把 ≈4.5× 聚合帽（实证 900 000 vs 200 000 字符）注入单次请求，触犯 006「绝对上限」禁止条 | `tools/orchestrator.rs:336`（`witness_push`）+ `:165/:184/:246/:309`（调用点）+ `:607` 定义、`:252`（预算唯一施加点）；`agent/turn.rs:39-67`（救援无预算）、`:1536-1541`（消费处） |
| TS-2 | P3 | 通用扩展通道硬编码 `Mcp` 层且 skip-on-collision：非 MCP 来源被误标为「MCP 工具」（实证拒绝文案 `"an MCP server tool"`），Mcp-over-LuaProject 方向由注册顺序而非层序决定 | `tools/mod.rs:872-891`（`register_extension`）、`:905-951`（`register_extension_replacing`） |
| TS-3 | P3 | 合约 006 漂移两处：内建清单少列 `ssh`/`AskUserQuestion` 却称「十一工具」；「取消超时中止」场景写 `block` 超时中止，与 067 及实现相反 | `specs/shadow-006-tool-system.spec.md:16`、`:136-143` |
| TS-4 | P4 | `ExtensionTier` 的枚举级文档自相矛盾：「Mcp 与 LuaGlobal 是 operator 侧同级、都不向 LuaProject 让步」与紧随其后的「LuaProject 胜 LuaGlobal」以及 `Ord`（LuaGlobal < LuaProject < Mcp）三者互斥 | `tools/mod.rs:779-800` |
| TS-5 | P4（静态推断） | tier 表与 tools 表分两次加锁写入（两个通道皆然），`register_extension_replacing` 中「两表只一起写」的注释为假：并发读者可观察「有 tier 无工具」，使 `(false, Some(_))` 臂对一个刚注册的空槽返回 `Replaced(...)` | `tools/mod.rs:882-889`、`:915-925`、`:943-950` |
| TS-6 | P4 | `execute*` 的公开契约未文档化且未防护：`original_order` 重复时静默丢调用（实证 2 调用只剩 1 个 outcome → 破 044 配对），越界时在执行路径内 panic（实证 `index out of bounds`，043 只护了工具体没护槽位索引） | `tools/orchestrator.rs:310`；`tools/mod.rs:1058-1064`（`ToolCallRequest` 字段无前提说明） |
| TS-7 | P4 | 测试夹具声明了不存在的装配事实：注释称「question id rides the asked set」（189 的实际机制是 `parks_on_operator`），而 `emit_permission_events` 只为 bash/ssh 置 asked；该测试在 asked 为空时同样通过（另一测试即如此），故不具判别力 | `tools/ask.rs:730-736`（注释）、`:819-824`（夹具注释与 asked 集） |
| TS-8 | P4 | 067 的类守卫 `test_tool_definition_fields_all_consumed` 只覆盖 10 个定义字段中的 6 个（子串匹配两文件拼接串），`outer_timeout_arg`/`parks_on_operator`/`self_bounded`/`main_agent_only` 不在其网内，却自称「每个字段」 | `tools/orchestrator.rs:1761-1790` |
| TS-9 | P4 | `ToolContext::with_skill_gate` 二次装配静默丢弃（`let _unused = …set(gate)`），与本文件其它 `with_*` 覆盖语义不一致 | `tools/mod.rs:711-714` |
| TS-10 | P4（可达性窄） | 子代理注册表用内建 `register` 复制工具（`subagent/mod.rs:570`），丢失扩展层来源：子注册表里 `is_builtin` 对扩展工具可能返回真，206 的 todo 提醒边界会在子代理里被误触发 | `crates/shadow-core/src/subagent/mod.rs:562-577`；消费点 `agent/turn.rs:357` |

## 已验证正确要点（抽样，均有测试或逐行核对支撑）

- **注册序与字节稳定**：`register` 用 `IndexMap::insert`，同名覆盖保持原位置（层序替换不会移动槽位）；`test_builtin_tools_registered_in_order` 钉死 12 位顺序（含 `ssh` 与 `AskUserQuestion`），`test_registration_order_stable` 钉字节稳定；`AskUserQuestion` 追加在固定十一件之后（append-only，189）。
- **路由与准入**：未知工具在 `registry.get` 处拒绝且不执行处理器（006 场景）；`skill_refusal_outcome` 是白名单的**唯一**过滤点，且位于整批激活检测之后（217 ②的 fail-closed 批内序，注释与 `agent/turn.rs:1307-1360` 的实际次序一致）；`Block` 调用被排除在并行段之外（067）。
- **并发与 panic 隔离**：`PARALLEL_LIMIT` 信号量在 spawn 前逐次 acquire（`test_parallel_gate_respects_semaphore_limit` 用 200 调用钉住帽）；并行段与 barrier 两条路径都对 JoinError 空缺槽位回填 `tool panicked`。
- **预算单源**：单结果 spill 判定与 `result_chars` 同一量（`materialize_result_counted`），聚合计量不读盘（`test_aggregate_budget_no_disk_read` 结构守卫 + `test_spilled_count_matches_char_count`）；图片结果按 181 修订不移入文本聚合帽（`test_image_result_excluded_from_aggregate_budget`）。
- **033 choke point**：`finish_outcome` 对 `external_output` 工具的 Ok/Err 两臂都过 `sanitize_for_model_context`，并依赖 `shadow-sanitize` 的 `is_data_block_wrapped` fixpoint 保证幂等（`test_external_output_error_path_sanitized`）。
- **超时分层**：`outer_timeout_arg` 读同一参数键并 `.min(MAX_EXEC_TIMEOUT)`；`tooling/mod.rs:2265-2271`（bash 内层）读法与值域与编排层逐字一致，两层不会分叉；`Block`/`parks_on_operator`/`self_bounded` 三豁免齐备且有对照测试（`test_block_vs_cancel_behavior_difference`、`test_ask_gated_call_is_exempt_from_per_call_timeout`、`test_self_bounded_tool_skips_outer_timeout`）。
- **spill 路径安全**：`spill_path` 只保留 `[A-Za-z0-9_-]`（`../../x` 类 call_id 无法逃出 spill 目录），空 id 回退 `result`，全局序号防同批重名；`file_url`/`file_url_path` 与 `shadow-protocol::uri` 单源且有往返测试。
- **park 纪律**：`ParkSlot` 的四条语义（stale replace 拒绝、dropped resolver 语义、id 不匹配不扰动、锁内组装）各有测试；`ParkQuestionGate::ask` 在 park 之后才回调 notify。
- **ask 工具**：schema 约束（1–4 问题、2–4 选项、header ≤ 12）由 `shadow-protocol::QuestionPayload::validate` 真执行（非纸面），越界报 `InvalidArguments` 且点名字段；CC 常量逐字转写有测试；park 与取消标志 select 竞争（153/169 同型）；无 gate 时返回显式错误而非 panic。
- **219 计时**：start sink 在 permit 到手后 / barrier 起跑前发送（排队不计），`duration` 在 per-call 包裹内计时，refused/unknown 无 start 无耗时——与 219 场景逐条对齐。

## 详细发现

### TS-1（P2）中断救援面（197 witness）绕开全部结果预算，可越过 006 的绝对上限

三处事实叠加：

1. **witness 记的是降级前的 outcome**。`witness_push` 在每条 outcome resolve 的当刻调用：

```rust
// orchestrator.rs:243-247（barrier 臂；批首两处在 :165/:184，并行段在 :309）
let outcome = match join.join_next().await {
    Some(Ok(ordered)) => ordered.outcome,
    _ => panicked_outcome(call_id),
};
witness_push(witness, &outcome);          // ← 此刻 outcome 尚未过聚合预算
outcomes[order] = Some(outcome);
```
2. **聚合预算只在批次末尾施加一次**，且只作用于**返回向量**：

```rust
// orchestrator.rs:252-255
apply_aggregate_budget(
    outcomes.into_iter().flatten().collect(),
    limits.aggregate_chars,
)
```
3. **救援回填路径不做任何预算**。中断时 turn 取 witness 内容直接展开为结果与消息：

```rust
// agent/turn.rs:39-67
fn interrupted_outcomes(tool_calls: &[ToolCallRequest], salvaged: Vec<ToolCallOutcome>) -> Vec<ToolCallOutcome> {
    // 用 salvaged 原样替换「interrupted by user」占位，无 apply_aggregate_budget、无降级
```

实证（`/tmp` 探针，`shadow-core` 公开 API）：

```
PROBE1  aggregate_chars=10000（探针收紧帽）
  returned inline total = 9144 chars      （4/5 已降级 = aggregate_degraded；合规）
  witness (= 救援输入) inline total = 45000 chars, entries = 5      ← 4.9× 超帽

PROBE1b 默认限额（single 50000 / aggregate 200000），20 调用 × 45000 字符
  returned batch inline total = 180576 chars   （合规，帽 200000）
  witness (= 救援输入) inline total = 900000 chars          ← 4.5× 聚合帽、>2× 绝对上限
```

后果：模型在一批里发起 N 个各返回 ≤50 K 的调用（例如 20 个 `read`），用户在最后一个尚未结束时按 Esc/Ctrl+C → 前 19 个**未经任何预算**的结果一次性内联进消息与下一次请求。这同时越过 006 的「每轮聚合 ≤ 200K 字符」与「绝对上限 100K tokens」，而 006 的「禁止做」明确写着「不把超过绝对上限的结果直接注入模型」。

需要注意的**张力**（不是辩解，是修复时必须一并考虑的约束）：197 的定案是「已完成调用保留真实 ToolResult 与消息」，本条的成因正是 witness 刻意保存「真实（未降级）结果」。因此修复不该退回「把完成的调用也标 interrupted」，而应让**救援回填与常规回填共用同一个预算施加点**——最小改法：在 `interrupted_outcomes` 组装出的向量上再跑一次 `apply_aggregate_budget`（把该私有函数提为 `pub(crate)` 即可），或在 `witness_push` 处改存「预算后视图」（但那样 witness 无法覆盖跨段累计，二者择一需要在 197 上补一条决策）。

附带一处**量纲注释漂移**（同一处代码，一并记录）：`ResultLimits::aggregate_chars` 的文档写「Max aggregate chars backfilled **per turn**」（`orchestrator.rs:31`），实现是每个 `execute*` 调用施加一次，而一个 turn 由多个 provider phase 组成（`agent/turn.rs:850` 在 phase 循环内调用 `execute_tool_calls`），即实际为**每 phase**。功能上这符合「单请求文本经济」的本意，但字段文档与 006 的「每轮聚合」措辞应与实现对齐（或明确「每请求/每批」）。

### TS-2（P3）通用扩展通道硬编码 Mcp 层，且不参与层序仲裁

```rust
// mod.rs:862-891
/// Registers an extension tool (lua / MCP / future plugin sources),
/// skipping it when its name collides with an already-registered tool …
pub fn register_extension(&self, tool: Arc<dyn Tool>) -> Option<String> {
    let name = tool.definition().name.clone();
    if self.tools.write()…contains_key(&name) { return Some(name); }
    self.extension_tiers.write()…insert(name.clone(), ExtensionTier::Mcp);   // ← 无条件 Mcp
    …
}
```

两个后果，实证其一：

```
PROBE2  register_extension("deploy")            -> None（注册成功）
PROBE2  随后 LuaProject 层同名接管              -> RefusedByTier("an MCP server tool")
PROBE2  incumbent 不变
```

1. **层标失真**：该方法的文档把它定义为通用扩展入口（含 lua），但体里把来源一律标成 `Mcp`。今天生产只有 `shadow-mcp` 走它（`shadow-mcp/src/wiring.rs:452` 与 `:221`），`shadow-lua` 已按 164 改走 replacing 通道（并有 CLI 结构守卫），所以尚无线上错误行为；但这是一处**潜伏陷阱**：任何新扩展来源按文档走这个「通用」入口，其名字即被钉成「MCP 工具」，project 层脚本永远无法接管，且拒绝文案会点名错误的层级。
2. **仲裁只看通道不看层**：`register_extension` 是 skip-on-collision（任何撞名都跳过），`register_extension_replacing` 才按 `Ord` 裁决。而 `Ord` 断言 `Mcp > LuaProject`（枚举文档：「Mcp：最高权威」「LuaProject … never takes over an MCP tool」），即**MCP 工具应当接管** project 脚本占用的名字。现实是两个通道各说各话：若 project 脚本先注册（lua 装配是同步的装配期行为，MCP 走后台任务异步落地），MCP 侧走 `register_extension` 只会 skip（`register_from_catalog` 不推 handle），于是**赢家由注册顺序决定**——正是 164 第四修订要废除的东西。透明性上还好：connected 落地路径会把 skip 报成 `tool(s) skipped by name collision (contract 077)` 警告（`shadow-mcp/src/wiring.rs:411-421`），操作者不会被完全蒙在鼓里。

建议：给 `register_extension` 增 `tier` 参数并改为内部调用 `register_extension_replacing`（MCP 传 `Mcp`），或至少在文档里明写「本入口只服务 MCP 层，其它扩展来源必须走 replacing 通道」，并把 `Mcp > LuaProject` 的方向在 164 里钉成显式决策（现状文档只写了「MCP 不被替换」，没写「MCP 替换 project 脚本」）。

### TS-3（P3）合约 006 的文本与实现漂移两处

**(a) 内建清单过时且自相矛盾**（`specs/shadow-006-tool-system.spec.md:16`）：

> 内建工具集与固定插入序：`read` / `ls` / `grep` / `glob` / `edit` / `write` / `apply_patch` / `bash` / `task` / `todo`，尾部追加 `web_search` / `web_fetch`（…既有十一工具前缀字节不变）

列举 10 个却自称「十一」；实际上第 9 位是 `ssh`（121 引入），第 12 位是 `AskUserQuestion`（189 引入）——`builtin_registry()`（`tooling/mod.rs:24-45`）与 `test_builtin_tools_registered_in_order`（`tooling/mod.rs:4693`）钉的正是含这两者的 12 位。006 是本面（`ToolRegistry`/`builtin_registry` 顺序）的权威文本，清单漏项意味着「新增内建工具」这一动作在权威合约里无对照面（189 的追加只在自己合约里声明）。另外场景选择器写 `test_builtin_tools_registered`，实际测试名是 `test_builtin_tools_registered_in_order`——子串匹配侥幸命中，selector 不是精确名。

**(b) 「取消超时中止」场景与 067 相反**（`specs/shadow-006-tool-system.spec.md:136-143`）：

> 假设 一个超过超时阈值的工具调用且 `interruptBehavior` 为 `block` / 当 超时触发 / 那么 调用中止且错误回填事件流

而 067（006 的 `depends`）明文定案「`Block` 不施加每调用超时、直接 await 到完成」，实现 `run_one` 与绑定的 `test_interrupt_timeout_aborts` 也确实用 `Cancel`（测试体内注释即写「(contract 067)」）。即：**006 的场景假设文本停留在 067 修复之前**，任何按 006 文本写的回归测试都会红。建议把该场景的假设改为 `Cancel`（或补一条 `Block` 不超时的场景）。

### TS-4（P4）`ExtensionTier` 枚举级文档自相矛盾

```rust
// mod.rs:779-800
/// The hierarchy is fixed:
/// `Mcp` and `LuaGlobal` are operator-side peers that never yield to
/// `LuaProject`; `LuaProject` (…) wins over `LuaGlobal`; nothing replaces
/// a built-in or an MCP server tool (077).
#[derive(…, PartialOrd, Ord)]
pub enum ExtensionTier { LuaGlobal, LuaProject, Mcp }
```

同一句话里「Mcp 与 LuaGlobal 同级、都不向 LuaProject 让步」与「LuaProject 胜 LuaGlobal」互斥；`Ord`（LuaGlobal < LuaProject < Mcp）站在后半句一边，`test_extension_tier_arbitration` 也钉 LuaGlobal 被 LuaProject 替换。变体自身的文档（`LuaGlobal: the lowest extension authority`、`LuaProject: … never takes over an MCP tool`）是对的，坏的是枚举级的摘要句。这是一眼可读的契约文本错误，且它是审阅者判断 TS-2 方向时的第一手依据——建议改写为显式三层序。

### TS-5（P4，静态推断）tier 表与 tools 表分两次加锁写入，「两表只一起写」的注释为假

```rust
// mod.rs:872-891（register_extension）
self.extension_tiers.write()…insert(name.clone(), ExtensionTier::Mcp);   // 锁 1 释放
self.tools.write()…insert(name, tool);                                   // 锁 2
```
```rust
// mod.rs:915-925（register_extension_replacing 的读取侧）
let replaced = match (
    self.tools.read().expect("tool registry lock").contains_key(&name),
    incumbent_tier,
) {
    // Free slot: register. (A stray tier without a tool cannot occur
    // — the two maps are only written together — and is treated the
    // same way.)
    (false, incumbent) => incumbent.is_some(),
```
`register_extension`（以及 replacing 的 943-950）都**不是**在同一个临界区里写两张表，所以「有 tier 无 tool」的中间态确实存在。若替换通道恰在窗口内读到该态：`(false, Some(tier))` 分支返回 `replaced = true`，随后以该 tier 的标签构造 `Replaced(...)`——对一个**刚注册、从未被替换**的空槽报告「替换了某层工具」，诊断失真（反之 943-950 的窗口则会让并发读者看到「新 tier + 旧 tool」）。诚实说明：我无法从 crate 外构造该竞态实证（两张表字段私有、无注入面），本条为代码读出的窗口，不是复现结论；实际触发需要并发注册，而注册在装配期基本单线程（MCP 后台落地与 lua 装配理论上可重叠）。修法很小：把 name 先取出、用一次 `tools.write()` 临界区同时完成两张表的写入，或让 stray tier 分支退化为「当空槽注册」并同步修掉注释。

### TS-6（P4）`execute*` 对 `original_order` 的前置条件无文档、无防护：重复即静默丢调用，越界即 panic

`ToolCallRequest.original_order` 的文档只有「Position in the original request; results backfill in this order.」（`mod.rs:1058-1064`），但实现把它当**数组下标**用（`outcomes[original_order] = …`）并要求唯一。实证：

```
PROBE4  两个调用共用 original_order=0  ->  outcomes.len() = 1（调用数 2），只剩 "a"
        → 「b」既无 ToolCallOutcome 也无 tool_result 消息，assistant_tool_calls 悬空
          （044 的 no-orphan 规则要求逐调用配对；provider 侧会 400）
PROBE3  original_order=7 而只有 1 个调用 ->  PANIC（index out of bounds: the len is 1 but the index is 7）
        at tools/orchestrator.rs:310
```

生产调用者只有 `agent/turn.rs:933`（`original_order: tool_calls.len()`，天然唯一且 < len），所以今天不可达；但 `execute`/`execute_asked`/`execute_asked_witnessed` 是 `pub`，`ToolCallRequest` 字段全 `pub`，embedder/SDK 直接构造即可踩中。两点建议：在字段文档上写清前置条件（唯一、`< calls.len()`），并把 `outcomes[original_order] = …` 改成带兜底的写法（越界/重复回填为一个具名错误 outcome 而非 panic）——043 已经确立「缺陷工具不得掀翻整个 turn」的纪律，槽位索引是同一纪律的漏网面。

### TS-7（P4）ask 测试声明了不存在的装配事实，且该测试无判别力

```rust
// ask.rs:730-736
async fn test_question_park_exempt_from_exec_timeout() {
    // …the call id rides the asked set — the same exemption the ask-gated
    // approval park uses — and the answer lands long past the budget…
```
```rust
// ask.rs:819-824（另一测试的夹具注释与 asked 集）
// The asked set mirrors the turn wiring (contract 189): question ids
// ride the per-call-timeout exemption…
let asked = HashSet::from(["call-a".…, "call-b".…]);
```

事实：189 的豁免机制是 `ToolDefinition::parks_on_operator`（189 决策原文：「park 豁免 per-call 超时与仅主代理可用为 ToolDefinition 定义属性位」），而 `asked` 集只由 `emit_permission_events` 填充，其 `match call.tool_name` 只认 `bash` 与 `ssh`（`agent/turn.rs:2064-2074`）——**question 的 call_id 在生产里永不进 asked 集**。因此：(1) 注释描述的接线不存在；(2) 夹具构造了一个生产不会出现的输入；(3) 该测试的断言不具判别力——`test_park_call_id_matches_tool_call_dispatch` 以**空** asked 集驱动同样的 park 并同样通过。测试本身的保护有效性由 `parks_on_operator` 提供（另有 `test_ask_definition_carries_park_attributes` 钉住该属性位），所以这是文档/夹具准确性问题，不是覆盖缺口——但注释会误导后续读者把 askset 当豁免来源。建议把注释改指向 `parks_on_operator`，并让夹具用空 asked 集（与生产一致）。

### TS-8（P4）067 的类守卫只覆盖 10 个定义字段中的 6 个

`test_tool_definition_fields_all_consumed` 的循环表只有 `name` / `description` / `input_schema` / `is_concurrency_safe` / `interrupt_behavior` / `external_output`，而 `ToolDefinition` 后来长到 10 个字段；后加的 `outer_timeout_arg`（006）、`parks_on_operator`（189）、`self_bounded`（208）、`main_agent_only`（189）都不在网内，且 `main_agent_only` 的消费点在 `subagent/`（守卫只读 `tools/mod.rs` + `orchestrator.rs`，机制上也抓不到）。而守卫的自我描述是「Every ToolDefinition field must be read somewhere on the execution path — a field present but unread is a dead contract surface」。这四字段确实都有消费点（逐行核对：`run_one` 三处、`subagent/mod.rs:564` 一处），所以不是虚设字段——但**下一次**新增字段时这个守护不住（正是 067 想防的「类」约束失效）。建议：表用宏/迭代覆盖全字段（或断言表长 == 字段数），并把 `main_agent_only` 的扫描面扩到 `src/` 全 crate。

### TS-9（P4）`with_skill_gate` 二次装配静默丢弃

```rust
// mod.rs:706-714
/// Attaches the skill activation boundary (contract 217)：… Set ONCE by the host at assembly time…
pub fn with_skill_gate(self, gate: SharedSkillGate) -> Self {
    let _unused = self.skill_gate.set(gate);      // ← 第二次调用静默无效
    self
}
```

`OnceLock` 的语义决定了第二次 `set` 必须被忽略，但这与其他 `with_*`（覆盖语义）不一致，且丢弃没有留痕：若某宿主路径按「重建上下文」的方式二次装配（例如先装默认快照、后装实际快照），会静默保留第一份快照且无处可察。最小改法：`debug_assert!` + 注释（或改 `OnceLock`→`Mutex<Option<…>>` 以支持覆盖）。同一文件 `cancel` 字段同形，但那里「late attach 一次」是显式设计（注释已说明），不构成问题。

### TS-10（P4，可达性窄）子代理注册表丢扩展层来源，206 的 todo 边界可能误触发

`child_registry_at_depth` 逐名复制父注册表的工具，用的是**内建**通道：

```rust
// subagent/mod.rs:562-577
let Some(registered) = self.registry.get(&tool) else { continue };
if registered.definition().main_agent_only { continue; }
…
if allowed && !denied { child.register(registered); }      // ← 内建 register，非扩展通道
```

`ToolRegistry::register` 注释明写「keeps its direct-insert semantics for the built-in registration path」，且不写 `extension_tiers`。于是子注册表里**一切工具读起来都是内建**：`is_builtin("todo")` 在子代理注册表上会对一个扩展工具返回真，而 206 的 todo 提醒边界正读 `is_builtin`（`agent/turn.rs:357`）→ 子代理会为「无法满足该提醒的 todo 工具」装提醒。可达性：需要父注册表里一个扩展来源占了 `todo` 名（内建 `todo` 存在时被 077 守卫挡住），即只有 Minimal 剖面（`minimal_core_registry` 六件无 `todo`）；而 Minimal 剖面又无 `task` 工具、不产生子代理——所以真实触发需要自定义 embedder 自行装配（审慎起见不列为常规路径缺陷，如实标注）。修法：子注册表复制走 `register_extension_replacing`（层随名携带），或让 `is_builtin` 的语义在子注册表构建时被显式重置。

## 设计观察（非缺陷，供登记/定夺）

1. **`allowed-tools` 的强制只在 read 面成立**：激活入口只有「read 工具读到 `SKILL.md` 源路径」与「斜杠提交」两条（217 ②/⑤定案），因此模型用 `bash cat .shadow/skills/X/SKILL.md` 或 `grep` 读同一文件**不会**激活、工具面不收窄。这不是实现偏差（217 明文如此定义），但意味着 `allowed-tools` 的安全价值是**合作性**的：它约束「读过 skill 的模型」，不约束「绕过 read 面的模型」。子代理面的 `SubagentSpec.allowed_tools`（018）才是不可绕过的强制位。若产品上希望 `allowed-tools` 具备安全属性，需要在 217 增订激活面（如 bash 的读取命令识别），建议先定夺再动手。
2. **图片结果的 meta 文本不过 033 清洗**：`finish_outcome` 的图片分支在 sanitize 之前 early-return（`orchestrator.rs:477-530`），meta（含模型给出的路径 + 尺寸）原样进消息 parts。已记于 `doc/review/shadow-core-tooling.md` TL-10（那侧源头），此处只作跨面登记，避免重复计项。
3. **`is_concurrency_safe` 是静态属性**：同名工具在不同剖面/包装器（`search_hint::hinted`）下沿用内层定义，`hinted` 的克隆保留了全部编排属性（已核对）。若未来出现「同一工具按参数是否可并发」的需求，需要另开声明位；当前无此需求，仅登记。

## 后续 / 修复顺序

1. **TS-1（P2）先修**：在救援回填路径复用 `apply_aggregate_budget`（提为 `pub(crate)` 或搬进 `tools/mod.rs`），补一条 `test_interrupt_salvage_respects_aggregate_budget`（20×45K 批 + 中断 → 断言注入总量 ≤ 聚合帽）；同时把 `ResultLimits::aggregate_chars` 的「per turn」措辞与 006 的「每轮聚合」措辞对齐到实现（每批/每请求）。若维持 197「保留真实结果」的定案不变，请在 197 补一条决策明写「救援面豁免聚合帽、仅受单结果帽约束」，二选一皆可，但不能既不修也不写明。
2. **TS-2**：给 `register_extension` 加 tier 参数（内部转调 replacing）或在文档上封死「只服务 MCP」，并在 164 显式钉 `Mcp > LuaProject` 的方向；顺带修正 TS-4 的枚举文档。
3. **TS-3**：006 原地修订（内建 12 件清单 + 场景假设 `Cancel` + selector 精确名）。这是权威合约文本，建议与下一个触及本面的实现轮同批修订。
4. **TS-6**：`original_order` 越界/重复改为具名错误 outcome（不 panic）并在字段文档写前置条件；补两条单测。
5. **TS-5 / TS-7 / TS-8 / TS-9 / TS-10**：卫生批次一次清掉（单临界区写两表 + 注释纠正；ask 测试注释与夹具改指 `parks_on_operator`；字段守卫补全 + 扫描面扩到 `src/`；`with_skill_gate` 加断言；子注册表复制改走 replacing 通道）。
