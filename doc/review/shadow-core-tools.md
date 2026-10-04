# 审核报告：shadow-core / tools 面（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前生产代码 + 旧 finding 逐条复核 + 跨面接口核对；未跑 cargo） |
| 规模 | 生产约 3513 行（`mod.rs` 1–1844 / `orchestrator.rs` 1–798 / `ask.rs` 1–474 / `park.rs` 1–180 / `skillgate.rs` 1–217），测试另约 3077 行 |
| 参照合约 | 006（主）+ 067/197/219/217/189 + 164/077/186/206/208 + 043/068 + 153/169 + 032/033 + 232（并核对 tooling/*、agent/turn.rs、subagent/mod.rs、shadow-lua/shadow-mcp 接口） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁（本任务禁跑）；未审 `tooling/` 工具体实现本体与 `agent` 主循环本体（只核接口）；竞态类结论为代码读出的窗口，非运行期实证 |

## 0. 结论摘要

**旧报告 10 条 finding 全部已修复**（226/229/231/232 批次及 2026-09-27 复审批落盘，合约文本与实现同步修订，见 §1）。主干仍然扎实：注册表双表单临界区写入（锁序 tiers→tools）、扩展通道统一走 `Ord` 仲裁、`original_order` 越界/重复回填具名错误、救援面共用聚合预算、067 字段类守卫闭合为 10 字段、子注册表按层标复制、`with_skill_gate` debug 断言——均有逐行证据。本轮**未发现 P1**：无生产可达 panic、无持久化损坏、无缓存前缀稳定性风险。

新发现集中在**一处合约-实现漂移（附加目录槽未随子上下文携带）**与**一处预算边界缺口（聚合帽被击穿后连图片一起降级）**，其余为卫生 / 稳定性 / 可观测性项。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N-1 | P3 | 聚合帽被击穿后 `degraded` 分支无差别降级后续**非 error** outcome，包括图片——与 181「图片隔离于文本经济」及该测试标题自相矛盾（测试只覆盖 image→text 方向） | `tools/orchestrator.rs:757-760`、`:779`、`:795` |
| N-2 | P2 | `child_context_for` 用 `ToolContext::new` 造新上下文，**从不携带父的 `additional_dirs` 槽**；字段文档与 232 场景「子上下文槽含 B（共享槽现读）」为假，且绑定测试实为 `context.clone()` 未走 builder | `subagent/mod.rs:528-604`；`tools/mod.rs:687-693`；`agent/mod.rs:9838-9849`；`specs/shadow-232...:295-302` |
| N-3 | P4 | spec 186 决策文本仍写 MCP 注册「仍走 `register_extension`」「禁止修改其跳过逻辑」，与 V-3 已改为 `register_extension_replacing` 的现状漂移 | `specs/shadow-186...:44`、`:205` |
| N-4 | P4 | `is_builtin` 文档仍称「todo reminder boundary」，但 174 已用任务工具族接替 todo 位，真实消费点是 `is_builtin("TaskCreate"/"TaskUpdate")` | `tools/mod.rs:1520-1524`；`agent/turn.rs:464`,`:1868-1869` |
| N-5 | P4 | `degrade()` 改写 reference 却保留降级前的 `result_chars`，一旦二次施加预算会按旧字符数再扣帽（当前无二次施加路径，属潜伏陷阱） | `tools/orchestrator.rs:793-797` |
| N-6 | P4 | `park.rs` 全部取锁用 `.expect("park slot lock")`（中毒即永久 panic），与同 crate 其它槽位 `PoisonError::into_inner` 恢复纪律不一致；`resolve_id_with` 还在锁内跑调用方闭包 | `tools/park.rs:90,105,115,134,152,164,174`；对照 `tools/mod.rs:594,614,668` |
| N-7 | P4 | 三类运行期错误文本不带工具名/调用 id：`"tool timed out"`、`"invalid tool call slot: …"`、`"spill failed: {e}"`，模型无法归因 | `tools/orchestrator.rs:562`、`:107`、`:695` |
| N-8 | P4 | ask 取消臂返回 Declined 但**不 resolve 槽位**，park 残留为 ghost（靠宿主显式 resolve 或下次 park 的 stale-replace 自愈），期间 `pending()` 可误报 | `tools/ask.rs:456-460` |

严重度定义沿用旧报告：P1=合约违反/崩溃/数据错误且生产可达；P2=明确缺陷；P3=健壮性/合约-实现漂移；P4=卫生/一致性。

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| TS-1 | 中断救援不经预算（witness 存降级前结果，救援直接注入 900K） | **已修复** | `orchestrator.rs:143-147` 新增 `apply_salvage_budget`；`agent/turn.rs:68-73` 在 `interrupted_outcomes` 内调用；测试 `turn.rs:3081`；006 spec 加 TS-1 修订注与场景 |
| TS-2 | `register_extension` 硬编码 `Mcp` 且 skip-on-collision | **已修复** | `mod.rs:1383-1390` 增 `tier` 参数并转调 `register_extension_replacing`；`mod.rs:1404-1447` 为唯一仲裁点；`shadow-mcp/src/wiring.rs:829`/`tool.rs:274` 携 `ExtensionTier::Mcp` |
| TS-3 | 006 文本漂移（内建清单漏项、`Cancel` 超时场景写错） | **已修复** | `specs/shadow-006...:16` 补 `ssh`/`AskUserQuestion` 成 15 位；`:22` 分层说明；`:143` selector 精确名；`tooling/mod.rs:31-55` 实注册序一致 |
| TS-4 | `ExtensionTier` 枚举级文档互斥 | **已修复** | `mod.rs:1274-1298` 重写为显式 `LuaGlobal < LuaProject < Mcp` 三层序 |
| TS-5 | 双表两次加锁写入、「两表只一起写」注释为假 | **已修复** | `mod.rs:1418-1419` 单对写守卫（tiers→tools）；`:1459-1462` 移除面同序；`extension_would_land` `:1485-1486` 同序读 |
| TS-6 | `original_order` 无前置说明、越界 panic / 重复静默丢调用 | **已修复** | `mod.rs:1610-1627` 写明前置条件；`orchestrator.rs:94-138` `validate_slots` 回填具名错误；测试 `:987` |
| TS-7 | ask 测试注释称 question id 进 asked 集（假），夹具无判别力 | **已修复** | `ask.rs:739-747` 改指 `parks_on_operator`；`:832-837` 夹具改空 asked 集；`:974` 钉属性位 |
| TS-8 | 067 字段类守卫只覆盖 6/10 字段 | **已修复** | `orchestrator.rs:2061-2110` 覆盖 10 字段 + 表长==字段数闭合断言，扫描面含 `subagent/mod.rs` |
| TS-9 | `with_skill_gate` 二次装配静默丢弃 | **已修复** | `mod.rs:1150-1160` `debug_assert!`；新增文档化幂等面 `attach_skill_gate` `:1171`；测试 `:2337` |
| TS-10 | 子注册表用内建 `register` 复制扩展工具，丢层标 | **已修复** | `subagent/mod.rs:670-674` 按 `extension_tier` 分流；读面 `mod.rs:1545-1552` |

旧 finding **仍存在 0 条**。旧报告的三条「设计观察」：allowed-tools 强制只在 read 面成立（217 明文，保持）、图片 meta 不经 033 清洗（**已修复**，见 §6）、`is_concurrency_safe` 为静态属性（保持）。

## 2. 本轮新发现

### N-1（P3）聚合帽击穿后连图片一起降级，与 181「图片隔离」相矛盾

```rust
// orchestrator.rs:757-760
        if degraded {
            degrade(outcome);
            continue;
        }
```
`apply_aggregate_budget` 只把 `budget_kind == "error"` 排除在降级之外（`:754-756`）；图片 outcome 的 `budget_kind` 是 `"image"`，因此在**任一文本结果先击穿 200K 帽之后**，排在后面的图片会命中 `degraded` 分支被改写为 `"aggregate budget exceeded (degraded)"`（`degrade` 见 `:793-797`），`ok=false`、像素丢失。

这与代码注释「images price as vision tokens, isolated from the tool-output text budget」（`:769-778`）和测试标题「The image must not poison the shared ledger for LATER text results either: images and text are isolated economies」（`:1587-1589`）的方向性主张不一致——测试只覆盖 **image→text**，从未覆盖 **text→image**。

- 可达性：一批 `read` 中先读若干大文本（各 ≤50K，≥5 条即可使合计过 200K）再读一张图片，图片所在槽位在向量尾部即被降级；`PARALLEL_LIMIT=8` 使同批混合完全可行。
- 建议修法：在 `degraded` 分支前对未计量 outcome（`Image`，以及 `result_chars: None` 的 `Spilled`）直接 `continue`（即「不计量也不被计量后果波及」），或把 `degrade` 的条件收敛为「该 outcome 自身有文本计量且已越帽」；并补 `test_image_after_text_overflow_survives` 反向用例。

### N-2（P2）`child_context_for` 从不携带 `additional_dirs`，232 场景/文档为假、绑定测试不判别

`ToolContext` 的字段文档承诺：

```rust
// mod.rs:687-693
    /// ... A shared cell, not a plain field: the subagent context
    /// builder and the sandbox root extension read the CURRENT set at call
    /// time, so a mid-session join reaches every consumer without a
    /// re-wire.
    pub additional_dirs: AdditionalDirsSlot,
```

但 `child_context_for` 用 `ToolContext::new` 造全新上下文，只逐字段克隆了 `permission/approval/sandbox/ssh/ssh_session/bash_command_prefix/web_search/file_history/read_state/lsp_edit/project_context/timeout` 等，**从未设置 `additional_dirs`（也未设 `additional_context`）**：

```rust
// subagent/mod.rs:533-535
        let mut child_context =
            ToolContext::new(self.context.cwd.get(), self.context.spill_dir.clone());
        child_context.permission = Some(gate);
```
`ToolContext::new` 里 `additional_dirs: AdditionalDirsSlot::default()`（`mod.rs:968`）→ 子上下文该槽恒为空（全仓库无 `additional_dirs.clone_from`，已 grep 确认）。

因此：
- 对 `ctx.additional_dirs.get()` 的任何子上下文消费者而言，`/add-dir B` 后子上下文读到空集，与 `specs/shadow-232...:295-302` 场景「当 `/add-dir B` 后构建 `child_context_for` / 那么 子上下文 `ToolContext` 附加目录槽含 B」直接冲突；
- 绑定测试 `test_child_context_sees_additional_dirs`（`agent/mod.rs:9838-9849`）实际做的是 `let clone = context.clone();`（Arc 共享），**从未调用 `child_context_for`**，因而不判别该场景；
- 当前运行期影响有限：子文件的沙箱准入走被克隆的 `sandbox`（其内部持有主槽克隆，`shadow-cli/src/lib.rs:809`），`additional_context` 由 runner 的 base 上下文供给子前缀（`subagent/mod.rs:1147`），所以尚无可观测错误；但字段契约与 spec 场景已然失真，任何新增子侧消费者都会静默看到空集。

建议修法：在 `child_context_for` 内 `child_context.additional_dirs.clone_from(&self.context.additional_dirs);`（与其余共享槽同法），并把 `test_child_context_sees_additional_dirs` 改为真正驱动 `child_context_for`（构造 spec + runtime）后断言。

### N-3（P4）spec 186 与 V-3 后的注册通道漂移

`specs/shadow-186...:44` 仍写「注册路径仍走 `register_extension`（077 冲突守卫语义不变）」，`:205` 写「禁止修改 077 冲突守卫语义（`register_extension` 的跳过逻辑）」。现状是 MCP 两调用点直调 `register_extension_replacing` 并上报替换（`shadow-mcp/src/wiring.rs:829`、`tool.rs:274`；`specs/shadow-006...:100-106` 的 TS-2/TS-4 修订注已宣告 skip-on-collision 通道退役）。建议随下一轮 164/006 同批原位修订 186 两处，保留旧文本注记。

### N-4（P4）`is_builtin` 文档残留 todo 语义

```rust
// mod.rs:1520-1524
    /// when no tool owns the name (contract 206 fix). The todo reminder
    /// boundary arms on this predicate, not on name presence: an extension
    /// tool named "todo" registers collision-free into a registry without
    /// the built-in ...
```
174 已用 `TaskCreate/TaskUpdate/TaskGet/TaskList` 接替原 `todo` 位，真实提醒边界读 `is_builtin("TaskCreate")/("TaskUpdate")`（`agent/turn.rs:464`、`:1868-1869`、`:2023`、`:2529`、`:2577`）。建议把文档与测试命名改为任务工具族（`test_is_builtin_...` 内的 "todo" 形参可保留为任意桩名，但注释语义应更新）。

### N-5（P4）`degrade()` 保留降级前 `result_chars`，二次施加会按旧计数扣帽

```rust
// orchestrator.rs:793-797
fn degrade(outcome: &mut ToolCallOutcome) {
    outcome.ok = false;
    outcome.reference = ToolResultRef::Inline("aggregate budget exceeded (degraded)".to_owned());
    "aggregate_degraded".clone_into(&mut outcome.budget_kind);
}
```
reference 被换成约 39 字符的标记，但 `result_chars` 仍是降级前的大计数。当前生产路径中 `apply_aggregate_budget` 只对每批施加一次、救援向量由 witness（降级前）独立构建，所以**无二次施加路径**；但 `apply_salvage_budget` 与常规路径一旦在将来组合（或 embedder 复用 outcome），已降级项会以旧计数再次吃掉帽子。建议 `degrade` 同时把 `result_chars` 置为标记长度或 `None`，消除该潜伏陷阱。

### N-6（P4）`park.rs` 取锁一律 `.expect`，与槽族中毒恢复纪律不一致

`park.rs:90/105/115/134/152/164/174` 全部 `self.slot.lock().expect("park slot lock")`；`resolve_id_with`（`:133-146`）也在持锁内调用外部传入的 `build` 闭包（`:136`）。同 crate 的槽位（`CwdSlot`/`AdditionalDirsSlot`/`session_id`/`lsp_*`）在有 panic 持锁时统一 `PoisonError::into_inner` 恢复（`mod.rs:594,614,668`）。一旦 `build` 或 `send` 路径曾 panic，`ParkSlot` 将永久 panic，而调用发生在编排任务内（被 `JoinSet` 隔离，不会掀翻 turn，但该 park 面自此不可用）。建议统一为中毒恢复（或至少把 `build` 移出临界区、先取 payload 再组装）。

### N-7（P4）关键运行期错误文本不带工具/调用身份

- `"tool timed out"`（`orchestrator.rs:562`）——不点工具名、不含超时值；
- `"invalid tool call slot: original_order {} ..."`（`:107`）——不点工具名/call_id；
- `"spill failed: {e}"`（`:695`）——不点工具/call。

模型据此无法归因（尤其一批多工具时）；ask 的 `NO_GATE_TEXT` 与 unknown/skill 拒绝文本都点名了约束，这三处是收口面的对称缺口。建议补 `{tool_name}`（超时再加 `{}ms`）。

### N-8（P4）ask 取消臂留下 ghost park，依赖宿主显式清理

```rust
// ask.rs:456-460
            let asked = gate.ask(call_id, &payload);
            let outcome = tokio::select! {
                outcome = asked => outcome,
                () = cancelled => QuestionOutcome::Declined,
            };
```
取消分支丢弃 `asked` future，但 `ParkQuestionGate::ask` 在丢弃前已 `slot.park(...)`（`ask.rs:377-380`），槽位仍持有一个 receiver 已死的 `Parked`。生产宿主在取消时显式 `resolve(Declined)`（`shadow-cli/src/interactive.rs:6751,6821`、`rpc.rs:587,763`、`serve` 面），因此线上无残留；但对只翻 cancel 标志的 embedder，`pending()`（231 面）会误报一个已取消的问题，直到下次 park 触发 stale-replace 才自愈。建议在取消臂内主动 `gate.resolve(Declined)`（幂等），把自愈责任收回工具自身。

## 3. 性能优化建议（编排、并发准入、锁、分配、预算物化）

1. **witness 对每条结果做完整深克隆**：`witness_push` 克隆整个 `ToolCallOutcome`（含 ≤50K 的 `reference` 文本）——`orchestrator.rs:426-433`（`slot.push(outcome.clone())` 在 `:431`），调用点 `:219/:235/:255/:318/:384/:404`。非中断路径同样为每条结果多付一次堆分配与会话内文本拷贝。建议 witness 存 `Arc<ToolCallOutcome>` 或仅存 `(call_id, reference)` 视图，把救援面读到的内容改成借用/共享。
2. **每序列调用克隆整份 asked 集**：`:283` `let asked = asked.clone();`，对同批多个 barrier（写）调用各克隆一份 `HashSet<String>`。建议改 `Arc<HashSet<String>>` 逐调用共享。
3. **每序列调用新建 `JoinSet` 并 spawn**：`:287-301`。写工具批（如多个 `TaskUpdate`）会为每个调用分配一个 `JoinSet` 与一个 task。可复用一个 `JoinSet` 连续 join，或对已知不会 panic 的路径直接用 `catch_unwind` 包裹的 `FutureExt`。
4. **每批新建 `Semaphore`**：`:249` `Arc::new(Semaphore::new(PARALLEL_LIMIT))`。句柄廉价但可提为 orchestrator 常驻字段，减少每批一次分配。
5. **`validate_slots` 每批新建 `HashSet`**（`:99`）：可忽略；若批规模大，可用 `Vec<bool>` 位图（`original_order < batch_len` 已知）。
6. **`degrade` 已讨论**（N-5）：清掉 `result_chars` 也顺带减少一次无意义的旧计数残留。
7. 图片聚合计量的方向修正（N-1）本身也是「预算物化」面的一致性优化：让未计量类 outcome 完全不进入 `degraded` 波及面，避免把 vision 经济的对象塞进文本经济的降级通道。

## 4. 易用性优化建议（工具卡、错误信息、ask 交互）

1. **错误文本点名身份**（同 N-7）：超时补工具名与毫秒；槽位错误补工具名/call_id；spill 失败补工具名。这是对模型与排障者最直接的可读性收益。
2. **`NO_GATE_TEXT` 已给出三条可行路径**（`ask.rs:99-102`），可作为其余错误文案的样板——建议超时/槽位错误也附「如何自救」（如「减小输入或改用行范围/分批」）。
3. **skill 拒绝文本**（`orchestrator.rs:69-72`）点名 skill 与白名单，良好；可补一句「重新读取其他 skill 或结束激活」的操作提示。
4. **工具卡**：本次仅静态核对，未见 queued/running 呈现问题（属 TUI 面，另有报告）；`ask` 的 park 通知在槽建立后立即触发（`ask.rs:379`），无 UI 竞态。
5. **`invalid tool call slot` 的批次上下文**：目前只说「out of range or duplicated for a batch of N calls」，未回显收到的 `original_order`（虽在 msg 里含 `{}`，但未含期望范围）。建议补 `expected 0..N`。
6. **ask 选项约束报错**由 `QuestionPayload::validate` 精确点名字段（`question.rs:241-283`），体验良好，无需改动。

## 5. 稳定性优化建议（竞态、超时、中断救援、park 纪律）

1. **park 中毒纪律统一**（N-6）：把 `.expect` 改为中毒恢复，并避免在锁内运行外部闭包。
2. **ask 取消自清槽**（N-8）：取消臂内主动 resolve，消除对宿主清理的隐式依赖。
3. **图片降级边界**（N-1）：让未计量 outcome 免于被 `degraded` 波及。
4. **witness 中毒语义**：`witness_push` 在锁中毒时静默跳过（`orchestrator.rs:434-440`），中断时 `agent/turn.rs:1820-1823` 把中毒 witness 当空 → 全部回填 interrupted，属「安全退化」；可加一条 debug 日志/断言以便观测，但不构成缺陷。
5. **中断宽限 120ms 固定**（`agent/turn.rs:CANCEL_UNWIND_GRACE`）：极端负载下已 join 完的调用可能落在宽限窗外被重标 interrupted；witness 已尽量缩小该窗（`V-4` 已把 panic/拒绝回填纳入 witness），当前设计可接受，建议在文档中明确「宽限窗外丢弃以保及时性」的取舍。
6. **`register` 与 `extension_tiers` 的交叉态**：内建 `register` 只写 tools、不清 tier；生产装配序（内建先于扩展、扩展通道拒绝内建名）保证不可达，但作为公开 API，若 embedder 先经扩展注册再 `register` 同名内建，`is_builtin` 会误判为 false。建议 `register` 里顺带 `extension_tiers.remove(name)`（或文档封死调用序），与 077 单源精神对齐。
7. **`AdditionalDirsSlot`/`CwdSlot` 的 `RwLock` 读内回调**：`AdditionalDirsSlot::read` 文档已声明「f 不得再写槽」（`mod.rs:629-637`），是唯一可死锁点，保持文档并建议在调试构建加 reentrancy 断言。

## 6. 通过的检查项

- **单源纪律**：
  - 033 清洗 choke point 在 Ok/Err 两臂都过 `sanitize_for_model_context`（`orchestrator.rs:668-669`、`:711-712`），依赖 `shadow-sanitize` 的 wrapped-shape 幂等，不叠 marker。
  - 单结果 spill 与聚合计量同源 `materialize_result_counted`（`mod.rs:1759-1778`），聚合不读盘（`orchestrator.rs:765-768`）。
  - 取消轮询单源 `cancel_poller`（`mod.rs:1802-1826`），ask 复用（`ask.rs:456`）。
  - 注册表锁序单源 tiers→tools，写/读/移除三面同序（`mod.rs:1418-1419`、`:1459-1462`、`:1485-1486`）。
  - 图片 meta 受信清洗单源：`image::image_meta_line` 经 `sanitize_trusted_content`（测试 `tooling/mod.rs:6994`），编排层不再二次处理，跨面一致。
- **unwrap/todo!/unimplemented!**：生产代码零 `unwrap()`、零 `todo!`、零 `unimplemented!`；测试中的 `panic!` 均为夹具。生产 `expect` 仅出现在注册表/park 锁与「semaphore never closed」，非结果路径。
- **lint 放宽**：scope 内无 file 级 `#![allow]`/`#![expect]`；仅两处 item 级 `#[expect]` 且带 reason（`mod.rs:41` struct_excessive_bools、`orchestrator.rs:335` too_many_arguments）。
- **平台门控**：`skillgate.rs` 的 `same_path` 按 `cfg(windows)`/`cfg(not(windows))` 分离（`:198-209`），且各平台有独立测试（`:381`/`:392`）；spill 路径净化、`file_url` 均平台中立（`mod.rs:1694-1739`）。
- **合约场景对齐（抽样）**：内建 15 位注册序与 `test_builtin_tools_registered_in_order` 一致（`tooling/mod.rs:31-69`、`:5560-5644`）；`original_order` 具名拒绝测试 `orchestrator.rs:987`；字段类守卫闭合 `:2061-2110`；救援预算测试 `turn.rs:3081`；扩展按层仲裁 `mod.rs:2288` 与场景 `test_extension_channel_arbitrates_by_tier` 同名可绑。

## 7. 建议优先级

1. **N-2（P2）**：`child_context_for` 补 `additional_dirs.clone_from`（一行）+ 把 `test_child_context_sees_additional_dirs` 改为真正驱动 builder；同步核实 232 场景语义。
2. **N-1（P3）**：修正 `apply_aggregate_budget` 的 `degraded` 波及面，图片/未计量 outcome 不受文本帽降级；补 text→image 反向用例。
3. **N-5 / N-6 / N-8（P4 稳定性）**：`degrade` 清 `result_chars`；`ParkSlot` 中毒恢复 + 闭包移出临界区；ask 取消臂主动 resolve。
4. **N-7（P4 易用性）**：三类错误文本补工具名/耗时。
5. **N-3 / N-4（P4 文档漂移）**：随下轮合约修订同步 186 与 `is_builtin` 文档。
6. **§3 性能项**：优先 witness 深克隆（1）与 asked 集克隆（2）——热路径每调用成本，改动小而收益直接。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：注册/编排/准入门的设计（006 四层、043 准入、208 `self_bounded`、219 起跑事件、189 问答、153/169/231 挂起门三族、164/077/217 扩展与 skill 闸）全部落地；差距在 PRD §6.7.2/§6.7.6 声明的工具接口元数据与编排 trace 未立约实现，及 232 子上下文附加目录槽未随 builder 携带、两处合约/文档漂移（186、`is_builtin` 注释）。

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-006-tool-system.spec.md:18` | 编排四层 `registry → router → orchestrator → 执行器` | 落地；`router` 折叠进 `execute_batch`（`registry.get`） | 一致（折叠实现） | `tools/orchestrator.rs:1-8,216-266` |
| `specs/shadow-006-tool-system.spec.md:19`；`doc/prd.md:370` | `isConcurrencySafe` 才并行、写/状态变更串行 | 落地（`Semaphore` + barrier） | 已实现 | `tools/orchestrator.rs:24,266-321` |
| `specs/shadow-006-tool-system.spec.md:21` | 结果预算：单结果 50K / 聚合 200K / 绝对 100K | 单结果 + 聚合落地；绝对上限无独立面 | 部分实现 | `tools/mod.rs:1671,1675` |
| `specs/shadow-006-tool-system.spec.md:21`（TS-1）/ `specs/shadow-197-interrupt-responsiveness.spec.md:19-53` | 中断救援回填同受聚合帽 | `apply_salvage_budget` 落地 | 已实现 | `tools/orchestrator.rs:143-147` |
| `specs/shadow-006-tool-system.spec.md:22` | `interruptBehavior` cancel/block、超时回填 | 落地 | 已实现 | `tools/orchestrator.rs:546-576` |
| `specs/shadow-208-subagent-budget-harvest-result-fix.spec.md:35` | `self_bounded` 豁免外层超时、禁 orchestrator 工具名匹配 | 落地（TaskTool=true） | 已实现 | `tools/orchestrator.rs:546`；`tooling/mod.rs:3103` |
| `specs/shadow-219-tool-start-observability-queued-state.spec.md:23-50` | `tool_call_started` 事件 + `duration_ms` + v22 迁移 | 落地 | 已实现 | `shadow-protocol/src/event.rs:289,1168`；`agent/turn.rs:1983-2001`；`shadow-tui/src/render/mod.rs:2892-2895` |
| `specs/shadow-189-askuserquestion-tool.spec.md:11-30` | `AskUserQuestion` schema / park / 定义属性 | 落地（`parks_on_operator=true`、`main_agent_only=true`） | 已实现 | `tools/ask.rs:326-430`（`:415-429`） |
| `specs/shadow-189-askuserquestion-tool.spec.md` / `specs/shadow-153-m4-permission-ask-approval-gate.spec.md:22-55` / `specs/shadow-231-serve-ws-control-face.spec.md` | 挂起门三族同 `ParkSlot` 纪律（陈旧替换即拒、解析者亡即拒） | 落地 | 已实现 | `tools/park.rs:21-180`；`tools/ask.rs:248`；`tools/approval_park.rs:32`；`shadow-cli/src/interactive.rs:44` |
| `specs/shadow-217-skill-allowed-tools-enforcement.spec.md:34-52` | skill 白名单编排层单点过滤、激活/拒绝事件 | 落地 | 已实现 | `tools/orchestrator.rs:66-95,234-246`；`shadow-protocol/src/event.rs:301-333` |
| `specs/shadow-164-m4-lua-agents-flags-extension-wiring.spec.md:116-133`；`specs/shadow-077-m2-lua-plugin-trust-hardening.spec.md` | 扩展注册层仲裁 `LuaGlobal < LuaProject < Mcp`；MCP 携 `Mcp` | 落地 | 已实现 | `tools/mod.rs:1269-1447`；`shadow-mcp/src/wiring.rs:829`、`tool.rs:274` |
| `doc/prd.md:360-364`（§6.7.2） | `Tool` 接口 `call(ctx, canUseTool, parentMessage, onProgress)`；`name`+`aliases`；`isReadOnly`/`isDestructive`/`isSearchOrReadCommand` | `Tool` trait 仅 `definition`/`run`；`ToolDefinition` 无 aliases/只读/破坏性/搜索折叠位 | 未实现（未立约） | `tools/mod.rs:1253-1263,43-79` |
| `doc/prd.md:391`（§6.7.6） | 每调用 trace（dispatch/handler/total duration）；失败归类 rejected/aborted/error/timeout | 仅总 `duration_ms`（219）；无分段计时与失败分类枚举 | 部分实现 | `shadow-protocol/src/event.rs:280,753`；`tools/orchestrator.rs:545` |
| `doc/prd.md:373`（§6.7.3） | 文件写串行（`file-mutation-queue`） | 未建独立队列；由状态变更工具 barrier 串行等价实现 | 一致（等价实现） | `tools/orchestrator.rs:272-321` |
| `specs/shadow-232-additional-working-dirs.spec.md:295-302` | `/add-dir B` 后 `child_context_for` 子上下文附加目录槽含 B | `child_context_for` 从不 `clone_from` `additional_dirs`（报告 N-2） | 未实现（潜伏） | `subagent/mod.rs:528-604` |
| `specs/shadow-186-m5-mcp-concurrent-startup.spec.md:44,205` | MCP 注册仍走 `register_extension`、禁改 077 跳过逻辑 | 实现已改 `register_extension_replacing`，spec 未回改（报告 N-3） | 文档未回改 | `shadow-mcp/src/wiring.rs:829`；`specs/shadow-186-m5-mcp-concurrent-startup.spec.md:44,205` |
| `specs/shadow-206-minimal-prompt-and-tools.spec.md:61` / `specs/shadow-174-m4-todo-status-and-reminder.spec.md` | `is_builtin` 文档「todo reminder boundary」 | 174 后提醒边界读 `TaskCreate`/`TaskUpdate`（报告 N-4） | 文档未回改 | `tools/mod.rs:1520-1524` |

**明确 deferred / excluded（非差距）**

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| MCP 工具接入 | `specs/shadow-006-tool-system.spec.md:389-392` | 排除（合约 012） |
| Lua 扩展工具 | `specs/shadow-006-tool-system.spec.md:389-392` | 排除（合约 015） |
| 权限审批细节 | `specs/shadow-006-tool-system.spec.md:389-392` | 排除（合约 007） |
| "always allow" / 会话级许可记忆 | `specs/shadow-153-m4-permission-ask-approval-gate.spec.md:197-203` | 明确排除 |
| timeout auto-continue、Other 图片粘贴、ctrl+g、plan mode、SDK gate 注入面、子代理提问 | `specs/shadow-189-askuserquestion-tool.spec.md:433-439` | 排除 / 后续合约 |
| 前缀放行 `p`、反馈输入、审批视图内规则编辑 | `specs/shadow-169-m4-approval-dialog-reliability.spec.md:105-115` | 产品扩张另立合约 |
| 多 skill 并发激活的槽集合/并集语义 | `specs/shadow-217-skill-allowed-tools-enforcement.spec.md:48` | 后续演进 |
| 子代理结果 spill 化 | `specs/shadow-208-subagent-budget-harvest-result-fix.spec.md:113-118` | 排除 |
