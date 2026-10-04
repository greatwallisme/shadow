# 审核报告：shadow-core / subagent 子模块（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前生产代码 + 旧 finding 逐条复核 + 消费/装配面核对；未跑 cargo） |
| 规模 | 生产 `subagent/mod.rs` 2411 行 + `subagent/tests.rs` 7173 行（合计 9584 行） |
| 参照合约 | 026/097/101/105/113/124/129/148/153/155/156/169/187/188/193/204/208/209/211/213/215/216 |
| 设计面 | `doc/subagent-mechanism-design.md`（存在） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未做真机 tmux 复现；未审其它 crate 本体（只核契约边界） |

**严重度定义**：P1 = 合约违反 / 崩溃 / 数据错误且生产可达；P2 = 明确缺陷；P3 = 健壮性 / 漂移 / 覆盖缺口 / 待定夺；P4 = 卫生。

## 0. 结论摘要

**旧报告（2026-09-23）的 11 条 finding + 5 条观察区全部已清偿**（以 commit `720dbb2`「S-1~S-11 全处置」为主体，后续 `b0c88cc`/`3cbe79e` 等补强；逐条证据见 §1）。当前生产主干质量高：单源纪律、嵌套归属、预算分账、失败/中断收割、去重账本都已落地且注释写清了「为什么」。本轮**未发现 P1/P2 级新缺陷**，只发现 2 条 P3 与 3 条 P4（其中 N-1 是旧报告未覆盖、与新代码（213 relay）伴生的稳定性缺陷，最值得修）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| N-1 | **P3** | 子代理 panic 或被父回合中断时，尾随 relay 任务因 `JoinHandle` 被 drop（而非 abort）而泄漏，每被中断一次累积一个 100ms ticker 任务 | `subagent/mod.rs:1383-1464`，drop 点 `:920-934` |
| N-2 | P3 | 覆盖 S-1 回归的守卫测试实际驱动的是 `cli_runtime_tuned`（调用方自带完整 base），**没有**经过 S-1 的修复点 `wire_runtime_capabilities_tuned`，修复点被回退也不会红 | `subagent/tests.rs:2048`（调用 `:2087`）对 `subagent/mod.rs:2355` |
| N-3 | P4 | 队列预算注释称「timeout 等于/小于 grace 一律 clamp 到 `MIN_QUEUE_BUDGET`」，但 `context.timeout == 1s` 时 `checked_sub` 返回 `Some(0)`，实际预算为 0（行为等价，注释失真） | `subagent/mod.rs:793-799`、`:158`、`:166` |
| N-4 | P4 | `specs()` 在锁中毒时静默返回空表 → 之后所有 spawn 恒 `UnknownAgent`；`set_specs` 用 `into_inner` 写回但不复位 poison，poison 语义与模块其余槽（relay/fingerprints）不一致 | `subagent/mod.rs:480-486`、`:445-451` |
| N-5 | P4 | `frozen_session_date` 对中毒锁 `.expect(...)` 直接 panic，与同文件其它槽「中毒即恢复」的约定相反 | `subagent/mod.rs:469-474` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| S-1 | base context 被裁 6 字段 | **已修复** | `subagent/mod.rs:2355 let base = (**context).clone();`（全拷贝，注释注明 whitelist 退役）；`child_context_for` 克隆 ssh/ssh_session/bash_command_prefix/web_search/file_history/read_state/lsp_edit/approval/project_context（`:516-556`） |
| S-2 | 三面投递重复 + relay 覆写 origin | **已修复** | 账本改 insert-on-match：`agent/events.rs:190-209`（forward_live_event）、`:212-224`（already_live_forwarded）；relay 只在 `event.origin.is_none()` 时贴子身份 `subagent/mod.rs:1432-1435`；`subagent_record_key` 为三面同源键 `protocol/event.rs:95` |
| S-3 | 187 critical 测试不交错/不落盘/断言恒真 | **已修复** | `tests.rs:3438` 重写为真父循环扇出 + `assert_per_origin_timelines`（`:3480`，每组 start/usage/stop 各一 + ts/时长重建 + `(origin,ts)` 全局唯一）+ `assert_origin_ranges_cross`（`:3564`）+ `assert_disk_summary_rebuildable`（`:3591`） |
| S-4 | 188 critical 回填序断言恒真 | **已修复** | `tests.rs:5719` 重写：真父批两 task + `PromptPacedProvider` 定速 + stop 时序证完成序反转 + `assert_tool_results_follow_declaration_order`（`:5679`）读第二相请求字节断言声明序 |
| S-5 | 「task 不阻塞同批」无法区分串并行 | **已修复** | `tests.rs:6960` 重写：注册**真** task 工具 + `ProbeTool` 在 task park 期间完成并 `Notify`；barrier 串行会超时红 |
| S-6 | 两 panic 隔离测试不制造 panic | **已修复** | 187 侧 `tests.rs:4638` 用 `PanickingTool` 经子编排器回填 Failed ToolResult（载荷 `SIX-BOOM`）；188 侧 `tests.rs:6392` 用 `PanicOnPromptProvider` 真子 future panic + `SIBLING-BOOM` |
| S-7 | 中断收割测试从不中断 | **已修复** | `tests.rs:6742` 用 `MixedProvider`（held park + quick 即完）+ `with_cancel_flag` + 产出后中途翻转 + `assert_harvest_timelines` |
| S-8 | 188 排队预算语义被 208 反修订且无修订注 | **已修复** | `specs/shadow-188-*.spec.md:22`（决策行改写+修订注）、`:64-70`（场景改 208 语义）；209 已对齐（`shadow-209-*.spec.md`） |
| S-9 | 子代理前缀缺 `available_agents` | **已修复** | `subagent/mod.rs:1128-1155`（清单 gate 绑注册表本身，`child_registry.get(TASK_TOOL_NAME)`）+ `tests.rs:4250`（有清单/越界无/默认无/白名单剔除四面） |
| S-10 | 子注册表丢扩展层来源 | **已修复** | `subagent/mod.rs:670-677` 按 `extension_tier` 分流 `register_extension`；`tests.rs:187` 钉扩展名 is_builtin 假 |
| S-11 | 组合失败静默降级 + 空前缀不设系统提示 | **已修复** | `subagent/mod.rs:1100-1112`（空注册表+无身份 → 显式 `Failed`；有身份 → warn 降级）+ `tests.rs:4139`/`:4172` |
| Obs1 | 指纹含日期，跨零点误警 | **已修复** | 会话共享冻结槽 `subagent/mod.rs:469-474` + `install_session_date_slot`（`:457`、`:2395`），同会话日期恒定 |
| Obs2 | 嵌套用量再聚合（跨 depth 禁相加） | **已备案** | `specs/shadow-187-*.spec.md` 含跨 depth 相加禁令；`aggregate_usage` `subagent/mod.rs:1652` 保持子树语义 |
| Obs3 | 无 gate 嵌入方不对称（fail-closed） | **已备案** | `specs/shadow-026-*.spec.md:80`、`:141` |
| Obs4 | 158 措辞与 187 实现冲突 | **已修复** | `specs/shadow-158-*.spec.md:113-117`（组合公式扩充+措辞归真） |
| Obs5 | 子代理不继承项目指令 | **已决策=继承** | `specs/shadow-158-*.spec.md:117`；实现 `subagent/mod.rs:516-556` + `tests.rs:4337`、`crates/shadow-cli/src/run.rs:8060` |

**旧 finding 仍存在条数：0。**

## 2. 本轮新发现

### N-1（P3，稳定性）尾随 relay 任务在子 future 被中断 / panic 时泄漏

**位置**：`crates/shadow-core/src/subagent/mod.rs:1383-1464`（relay 生命周期）、`:920-934`（cancel/panic 收容）。

**详细分析**：每个 child turn 会在 `run_child` 内 `tokio::spawn` 一个 relay 任务（`:1389`）尾随子代 `events_mirror`。正常路径在 `run_turn().await` 返回后显式 `handle.abort()`（`:1462-1464`）。但 `run_child` 还有两条非正常退出：其一，父回合中断时 `run_gated` 的 `tokio::select!`（`:930`）直接 drop `catch_unwind(child)` future，`run_child` 的栈被析构；其二，子 future panic 时 `catch_unwind` 捕获（`:930-933`），析构同样发生。两条路径上 `relay: Option<JoinHandle>` 都只是**被 drop**——tokio 的 `JoinHandle` drop 语义是 detach（任务继续跑），**不是** abort。于是泄漏的 relay 永远每 100ms 唤醒一次（`:1393-1397` 的 `interval`），持续持有 `Arc<events_mirror>` 与一个 sender 克隆。去重集合（`:1402` `forwarded`）使它此后不再推记录，所以不是正确性问题，而是**每次被中断/panic 的委托累积一条常驻任务 + 定时器**；长会话里中断次数无上界时无界增长。

现有 `test_parent_interrupt_aborts_all_children`（`tests.rs:6581`）与 `test_sibling_panic_isolated`（`:6392`）都会触发这条路径，但断言只看结果集，观测不到任务泄漏。

**建议修法**：把 relay 句柄包进一个 `Drop` 即 `abort()` 的守卫（自建 `struct RelayGuard(JoinHandle)` + `impl Drop`，或引入 `tokio_util::task::AbortOnDropHandle`），使 abort 对三条退出路径都成立；或在 `run_child` 外层用 `scopeguard` 式结构。补一条测试：中断后让 runtime 静默若干 tick，断言无 relay 仍在运行（可通过在 `forwarded` 后加计数/用 `tokio::runtime` 的 task 数间接观测，或结构守卫钉住 `abort` 的 Drop 形态）。

### N-2（P3，测试覆盖）S-1 回归守卫未经过修复点

**位置**：`crates/shadow-core/src/subagent/tests.rs:2048`（`test_wire_assembly_child_context_carries_inherited_faces`），调用点 `:2087`；对应修复点 `crates/shadow-core/src/subagent/mod.rs:2355`。

**详细分析**：该测试注释自称「drives `child_context_for` through the assembly constructor itself」，但实际调用的是 `super::cli_runtime_tuned(provider, registry, Arc::new(parent), ...)`（`:2087`）——它接收调用方传入的**完整** `parent`，因此只验证了 `child_context_for` 是否逐字段克隆。S-1 的真实病灶在更上层：`wire_runtime_capabilities_tuned` 曾把父上下文裁成 6 字段喂给 `cli_runtime_tuned`（修复为 `:2355` 的 `let base = (**context).clone();`）。若有人把 `:2355` 回退成白名单，本测试仍然全绿——修复点无守卫。CLI 侧 `invariant_guards.rs:929-947` 只做字符串检查（`shared.subagent = Some(` / `with_compactor(`），也不覆盖该行。

**建议修法**：让守卫真正走生产装配——用带 ssh/web_search/bash 前缀/file_history/lsp_edit/approval 的父上下文调用 `wire_runtime_capabilities_tuned`，从返回的 `wired.subagent` 取出 runner（downcast 到 `TaskRunner`，或用 `cfg(test)` 的 `runtime()`），再断言 `child_context_for` 携带这些面；或加一条结构守卫钉住 `wire_runtime_capabilities_tuned` 内的 `let base = (**context).clone();`。

### N-3（P4，注释/边界）队列预算在 `timeout == grace` 时得 0 而非 1ms

**位置**：`crates/shadow-core/src/subagent/mod.rs:793-799`；常量 `:158`（`QUEUE_ADMISSION_GRACE = 1s`）、`:166`（`MIN_QUEUE_BUDGET = 1ms`）。

**详细分析**：`admission_from_context` 用 `self.context.timeout.checked_sub(QUEUE_ADMISSION_GRACE).unwrap_or(MIN_QUEUE_BUDGET)`。注释（`:788-792`、测试 `tests.rs:5111` 的叙述）称「at or below the admission grace clamps to `MIN_QUEUE_BUDGET`」。但当 `timeout` **恰等于** 1s 时 `checked_sub` 返回 `Some(0)`，预算为 0ms 而非 `MIN_QUEUE_BUDGET`。由于 tokio 的 `timeout` 先 poll 内层 future，空闲许可在 0ms 下仍立即成功，行为与 1ms 等价；仅注释与实现口径不一致（`0` 不是「positive」）。属文档失真，不构成行为缺陷。

**建议修法**：把条件改为 `checked_sub(...).filter(|d| !d.is_zero()).unwrap_or(MIN_QUEUE_BUDGET)`，或把注释改为「严格小于 grace 时 clamp」。

### N-4（P4，中毒语义）`specs()` 中毒静默返回空表

**位置**：`crates/shadow-core/src/subagent/mod.rs:480-486`（`specs`）、`:445-451`（`set_specs`）。

**详细分析**：`specs()` 用 `.read().map(clone).unwrap_or_default()`——锁中毒时返回空表，随后 `spec()` 恒 `None`，所有 spawn 报 `UnknownAgent`，且该状态持续到会话结束。`set_specs` 虽用 `err.into_inner()` 写回，但 `PoisonError::into_inner` **不复位** poison 标志，后续 `specs()` 仍返回空。同文件其它槽（`live_channel`、`fingerprints`）走「中毒即降级/继续」语义，此处与之不一致。poison 需持锁 panic 才发生，而这两个函数本身不 panic，故生产不可达；列为卫生项。

**建议修法**：统一用 `unwrap_or_else(PoisonError::into_inner)` 读取（与 `take_events`「锁中毒后仍可继续追加」的约定一致）。

### N-5（P4，中毒语义）`frozen_session_date` 对中毒锁 panic

**位置**：`crates/shadow-core/src/subagent/mod.rs:469-474`。

**详细分析**：`slot.write().expect("session date slot lock")`——若该 `RwLock` 中毒则 panic。它在 `compose_child_prefix` 中被调用，且该调用发生在 `run_gated` 的 `catch_unwind`（只包 `run_child`）**之外**，因此 panic 会向上逃逸到 `run_at_depth` future，最终由工具层 043 回填为 Failed tool result（不炸进程度），但与模块「共享槽中毒即恢复」的约定相反（relay 注释 `:1398` 明说「every shared runtime slot already recovers from a poisoned lock」）。

**建议修法**：改用 `unwrap_or_else(PoisonError::into_inner)`。

## 3. 性能优化建议（并发扇出、结果预算、事件转发、分配）

1. **relay 无条件 spawn**（`subagent/mod.rs:1383-1389`）：只要 `live_channel` 锁可读就 `tokio::spawn`，并未检查当前是否有 receiver 在听。hook 派生的子代理、以及 `take_live_receiver` 对 depth≠1 恒返回 `None` 的嵌套子代理（`:2021`），其 turn 都会白开一条 100ms ticker 任务。建议在 runtime 记录「本段是否有活动 receiver」，无 receiver 时跳过 relay；该改动同时缓解 N-1 的漂移面。
2. **`subagent_record_key` 每面重序列化整条 kind**（`protocol/event.rs:95-113`，注释自称 2-3 次/记录/turn）：对高频 delta 流是可观 CPU。可考虑在 `Event` 侧车缓存一处 key（不改 wire schema，用内存 side table），或对 payload 用更廉价的稳定哈希输入。
3. **每个 spawn 重复建子注册表**：`compose_child_prefix`（`:1084`）与 `run_child`（`:1297`）各调一次 `child_registry_at_depth`（遍历父注册表 + 复制工具 + 分配）。可把 compose 那次的 registry 结果复用给 `run_child`。
4. **每个 spawn 整表克隆**：`spec()`（`:498-507`）经 `specs()` 克隆整个 `Vec<SubagentSpec>` 再线性查找；`spec_pairs_impl`（`:513-520`）又克隆一次用于清单渲染，且清单每次 spawn 重算。可返回借用或按 spec 表版本缓存清单字符串。
5. **`take_live_receiver_impl` 每段新建 mpsc channel**（`:348-357`）：即使该段无任何 spawn 也分配。可在首条 `live_send` 时懒建，或复用通道。
6. **子日志 per-batch fsync**（`crates/shadow-rollout/src/subagent_log.rs:146-153` `sync_all`）：`persist_subagent_logs` 对每个子分组各 open/append/fsync 一次；高频转发下可合并为单次写 + 单次 fsync。

## 4. 易用性优化建议（子代理观测、错误信息、工具描述）

1. **队列超时错误信息缺上下文**：`subagent/mod.rs:776-780` 报 `"subagent queued past the admission budget"`，既无 agent 名也无预算值；建议带上 `agent` 与 `budget_ms`，便于定位是哪个委托因闸饱和失败。
2. **`UnknownAgent` 不列可用名**：`SubagentError::UnknownAgent(String)`（`:63-64`）在模型拼错 agent 名时只回 `no agent definition named \`x\``；建议附上 `spec_pairs_impl` 的名字列表，与 `task` 工具描述里的 available_agents 指引闭环。
3. **`task` 工具描述未显式说明默认不可再 spawn**：`tooling/mod.rs:3108-3114` 描述提到并发闸，但未说明默认 `max_depth=1` 下子代理自身没有 `task` 工具（D9 之后）。模型在嵌套场景可能反复尝试再委托，建议在描述或 `agents` 清单措辞中点明「子代理默认不能继续派生」。
4. **`SubagentCacheGuard` 在合法 reload 后会持续告警**：`fingerprints` 基线「首写为准、永不覆盖」（`:869-880`），因此 `/reload`（228）改过某 agent 定义后，该名字此后**每次** spawn 都命中 guard（与「定义热改」以外的原因如 depth 不同同样触发）。建议在告警文案/归因上区分「定义漂移」与「本会话首次变更」，避免噪音掩盖真实漂移（与旧报告 Obs1 同族，Obs1 已修但此处仍存）。

## 5. 稳定性优化建议（结果回收、超时、去重、中断）

1. **修 N-1**：relay 句柄必须 `Drop→abort`，否则中断/panic 累积常驻任务。
2. **中毒锁统一恢复**：N-4/N-5 两处（`specs`、`frozen_session_date`）改成 `PoisonError::into_inner`，与 `take_events`/`live_send`/`fingerprints` 的既有约定一致。
3. **去重键的同毫秒碰撞**：`subagent_record_key` 以 `(origin, ts, kind)` 为键；同一微秒内两条 payload 完全相同的记录会被吞掉一条（`protocol/event.rs:104-112` 自认「accepted margin」）。父可见的**报告文本**不受影响（`run_child` 在去重前已从 `turn_events` 派生），只影响事件流/TUI/JSONL 的完整观测。建议在 187 附录明确写清，或给 key 加入一个记录内计数（不改 wire）。
4. **队列预算边界（N-3）**：`timeout == grace` 归零虽行为等价，仍建议按注释语义 clamp，避免将来 0ms 在别的 tokio 版本/路径上变为即时失败。

## 6. 通过的检查项

- **单源纪律**：`compose_child_prefix`（`subagent/mod.rs:1079-1190`）一处同时产出系统提示词与指纹材料（同字节）；`TASK_TOOL_NAME` 常量贯通注册表过滤/指纹/工具错误面（`:106`）；`child_may_spawn`（`:2040`）一条准入规则驱动注册表过滤 + 指纹材料 + `child_runner_for` 三面；`DEFAULT_MAX_DEPTH`/`DEFAULT_SUBAGENT_CONCURRENCY` 派生自 `shadow-config`（`:120`、`:137`）；`fingerprint_spec` 与 `SubagentSpec` 同文件（`:2090`）。
- **深度守卫**：`depth <= max_depth` 单规则；默认 `max_depth=1`（D9）下 `task` 结构性从子注册表剔除（`child_registry_at_depth` `:635-690`），runner 与注册表由同一规则决定（`child_runner_for` `:600`）。
- **预算与截断（097/105/113/208/209/215）**：报告 8000（`SUBAGENT_TEXT_TOKEN_CAP`）与 tool-only 回落 1000（`RESULT_TOKEN_CAP`）分账；`saw_text_delta` 是截断前判别式（`:1290-1305`、`:1560-1580`）；截断标记至多一枚（`place_truncation_marker` `:1789`）；单点计费结构守卫 `test_tail_budget_charge_is_single_sited`（`tests.rs:7051`）。
- **失败/中断收割（187/188/208/216）**：`run_gated` 的 `catch_unwind` + cancel select 在已准入相位内收容 panic/中断（`:920-934`），`finish_gated` 补 error/usage/stop(ok:false)（`:964-1027`），`FailedWithRecords` 让记录集随错误回收（`:76-82`）；排队超时合成 stop(ok:false)（`:754-762`）；`abandoned_stream_indices` 让停滞文本不进报告（`:1288`）。
- **去重与转发（187/188/213）**：三面投递用同一记录指纹键 + insert-on-match 账本（`agent/events.rs:190-224`）；relay 只给无 origin 的记录贴子身份（`subagent/mod.rs:1432-1435`）；`live_forwarded` 每回合清空（`agent/turn.rs:269`）。
- **权限边界（026/032/189）**：`RestrictedGate` 对 `never` 一律 Deny、其余 defer 父 gate（`:227-250`）；子注册表按 allow/deny 交集 + `main_agent_only` 结构性剔除（`:660-665`）。
- **落盘策略（187/211）**：`persists_mid_turn` 只放行生命周期/usage/guard/CacheBreakAlert/FileChangeNotice/LuaRunReport/Error + 父事件（`protocol/event.rs:1421-1460`）；子日志按 `origin.subagent_id` 分流且做路径安全过滤（`shadow-rollout/src/store.rs:1120-1145`、`subagent_log.rs:47-56`）。
- **代码纪律**：生产段零 `unwrap()`/`todo!()`/`unimplemented!()`、零 file 级 allow、零 `unsafe`；3 处 `.expect("...lock")`（`:473`、`:1867`、`:1985`/`:2004`）+ 1 处可证 `unreachable!`（`:1015`）+ 2 处带 reason 的 `#[expect]`（`:1279`、`:1283`）。未发现为过测放宽 lint 的痕迹。

## 7. 建议优先级

1. **N-1**（P3，稳定性，生产可达）：relay 用 `Drop→abort` 守卫，补中断/panic 后无泄漏的守卫测试。
2. **N-2**（P3，覆盖缺口）：把 S-1 守卫改走 `wire_runtime_capabilities_tuned`，或加结构守卫钉住 `:2355`。
3. **§4 第 1/2 条**（低成本易用性）：队列超时错误补 agent/预算；`UnknownAgent` 附可用清单。
4. **N-3 / N-4 / N-5**（P4）：按注释语义 clamp 边界 + 两处中毒锁统一恢复。
5. **§3 性能项**（relay 懒建、去重键缓存、子注册表/清单复用、子日志 fsync 合并）按实测收益排序推进。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：D1/D3/D5/D6/D7/D8/D9 的主干均已接线且生产可达（origin/fingerprint/usage/gate 都有真实生产路径），真正的差距是 D2 的 live 转发以 100ms 轮询子镜像实现（非设计稿「每回合产出即 send」）、187 合约声明的 Done 折叠 `N tools` 字面未实现、D7「跨 spawn 命中可验证」未落成运行时证据；D6/D8 的**设计稿正文**与 prd 的并行扇出条目属文档未回改。

### 8.1 逐条差距表

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据（file:line） |
| --- | --- | --- | --- | --- |
| `doc/subagent-mechanism-design.md:25-28`（D1） | `Event.origin` 附加字段；子事件由 runtime 打标；废除 drain 时 `turn_id` 覆写 | 已接线：`origin` 字段落地、子事件在 relay 面贴 `EventOrigin`、生产段无 `.turn_id` 赋值 | 一致 | `shadow-protocol/src/event.rs:43,51-61`；`subagent/mod.rs:872-885,1432-1435`；守卫 `subagent/tests.rs:2899` |
| `doc/subagent-mechanism-design.md:30-32`（D2） | `run_child` **每回合产出即 send**；父循环 select 收信转发；不再持有整段缓冲 | 落地形态不同：每 child turn 内 `tokio::spawn` 一个 **100ms `interval` 轮询** `events_mirror` + `try_send` 的 relay；父在 `run_turn` 内 `take_live_receiver` + `select!` 消费 | 偏离（机制，非缺陷） | `doc/subagent-mechanism-design.md:31`；`subagent/mod.rs:1389,1397-1402,1385`；`agent/turn.rs:1653,1680-1730` |
| `doc/subagent-mechanism-design.md:34-36`（D3） | 只落盘 `SubagentStart`/`SubagentStop`/`SubagentUsage`；逐 delta 进度 TUI live-only 不入盘 | 已实现：`persists_mid_turn` 白名单放行三类子代理行，delta 被挡；`SubagentUsage` 落盘 | 一致 | `shadow-protocol/src/event.rs:1421-1460`；`subagent/mod.rs:1000-1013` |
| `doc/subagent-mechanism-design.md:38-40`（D4） | 运行行 `agent_name (desc) · elapsed · 动作 · tokens`；完成折叠 `Done · duration · **N tools** · tokens · ok` | 运行行全落地（label+elapsed+last_action+tokens）；**Done/Failed 折叠只有 `Done · duration · tokens · ok`，无 tools 计数**（`SubagentRow` 也无 tool 计数槽） | 部分实现（缺合约声明的 `N tools`） | `doc/subagent-mechanism-design.md:39`；`specs/shadow-187-subagent-attribution-observability.spec.md:56`；`shadow-tui/src/render/mod.rs:2316-2337`（运行）、`2340-2348`（Done）、`:451-500`（Row 结构无 tool 计数）；测试 `:15152` 未断言 tools |
| `doc/subagent-mechanism-design.md:43-47`（D5） | `TaskTool` 改并发安全；`Semaphore` 默认 4；`[agents] subagent_concurrency` 可配 | 已实现：`TaskTool` `is_concurrency_safe=true`，`gate: Arc<Semaphore>` 默认 4，config 键解析 | 一致 | `tooling/mod.rs:3092,3107-3122`；`subagent/mod.rs:272,332-336`；`shadow-config/src/lib.rs:1585,1625-1656` |
| `doc/subagent-mechanism-design.md:49-56`（D6） | 深度守卫可配；默认档（D9 后）1，孙代默认不可达；`task` 结构性过滤 | 已实现：`DEFAULT_MAX_DEPTH=1`，`child_may_spawn` 单规则过滤 `task`，config 键保留为可复活休眠面 | 一致；设计稿正文「默认 2」未回改（文首有显式注记，非缺陷） | `shadow-config/src/lib.rs:1595,1639-1656`；`subagent/mod.rs:2019-2020,635-644`；`doc/subagent-mechanism-design.md:49,54`（注记 `:50-53`） |
| `doc/subagent-mechanism-design.md:58-61`（D7） | 前缀哈希进 `SubagentStart.fingerprint`；同名漂移发 `cache_guard` 警告（不阻断） | **真接线**：`compose_child_prefix` 产物 FNV-1a 进 `SubagentStart.fingerprint`，首写基线漂移发 `SubagentCacheGuard` | 一致 | `subagent/mod.rs:842-867,1079-1130`；`shadow-protocol/src/event.rs:435-443,755-768` |
| `doc/subagent-mechanism-design.md:60`（D7 后半） | 「跨 spawn 缓存命中可验证：同指纹 + 同 provider = 首回合前缀字节稳定」 | 仅有「同会话同名 fingerprint 相等」与「指纹=组合前缀 hash」的结构性论证；**无一条测试用真实/捕获 provider 证明两次 spawn 的首回合前缀字节相同** | 部分实现 / 待核实 | `doc/subagent-mechanism-design.md:60`；`subagent/mod.rs:1079-1130`（材料与前缀同字节）；`specs/shadow-187...spec.md` fingerprint 场景族（`test_fingerprint_stable_same_session`/`...differs_across_agents`） |
| `doc/subagent-mechanism-design.md:63-65`（D8） | stop 发 `SubagentUsage`；TUI Done 行显示 tokens；audit/JSONL 可查 | 已实现；设计稿 field 名单（kind 内 `subagent_id`、`cache_hit`/`miss`/`turns` 命名）随 187-F23「归因统一走 origin 单源」未回改 | 一致；文档未回改 | `doc/subagent-mechanism-design.md:64`；`shadow-protocol/src/event.rs:743-751`；`shadow-audit/src/lib.rs:206-218`；`shadow-tui/src/render/mod.rs:2344-2356` |
| `doc/subagent-mechanism-design.md:67-69`（D9） | 父中断 abort 全部子；子 `SubagentStop{ok:false}`+Failed；兄弟隔离 | 语义已实现（cancel select 在准入相位内、`failure_stop_records` 补 stop）；但 relay 任务在中断/panic 被 drop（detach）泄漏 | 部分实现（主语义一致；relay 泄漏见 N-1） | `subagent/mod.rs:905-934,1000-1013,1023-1050,1462-1464`；N-1 `subagent/mod.rs:1383-1464` |
| `doc/subagent-mechanism-design.md:71-76`（D10） | 不做：独立 JSONL / 跨 spawn resume/pool / inter-agent 邮件 / 子代理直连 | 均未做 | 一致（excluded，非差距） | `doc/subagent-mechanism-design.md:71-76` |
| `specs/shadow-187...spec.md:56`（观测面契约） | TUI live 行 + Done 折叠 `N tools`；origin/live/usage 生产可达 | origin 与 usage 生产可达；live 运行行可达；**Done 折叠缺 `N tools`** | 部分实现 | 同上 D4 行证据 |
| `specs/shadow-188...spec.md`（扇出面契约） | 有界扇出/回填序/兄弟隔离/取消传播生产可达 | 已实现 | 一致 | `tooling/mod.rs:3115-3122`；`subagent/mod.rs:272,332`；`shadow-config/src/lib.rs:1585` |
| `specs/shadow-213...spec.md`（TUI 实时视图契约） | Ctrl-R 实时视图、4096 环形缓冲、运行日志装载、format id 校验 | 已实现 | 一致 | `shadow-tui/src/render/subagent_view.rs:23,105`；`shadow-rollout/src/subagent_log.rs:74-91`；`shadow-cli/src/interactive.rs` 接线 |
| `doc/prd.md:55,301,953`（§1.3/§6.3/远期 roadmap） | 并行子代理扇出列为 non-goal / roadmap | 188 已实现并行扇出，prd 未回改 | 文档未回改 | `doc/prd.md:55`（§1.3 非目标）、`:301`（§6.3）、`:953`（roadmap 表） |

### 8.2 明确 deferred / excluded（非差距）

| 项 | 出处 | 说明 |
| --- | --- | --- |
| 子代理独立 JSONL 文件 | `doc/subagent-mechanism-design.md:72` | 归因字段化后无必要，设计即排除；实现单文件 + origin（一致） |
| 跨 spawn 子代理 resume / pool | `doc/subagent-mechanism-design.md:73`；`specs/shadow-187...spec.md`「排除范围」 | 留 189 评估，非本轮范围 |
| 加密 inter-agent 邮件 / 子代理间直连 | `doc/subagent-mechanism-design.md:74-76` | v1 无此需求，明确排除 |
| fanout 语义下的自动 token 预算联动 | `specs/shadow-188...spec.md`「排除范围」 | 专项预算器留后续合约（现靠深度守卫 + 结果帽） |
| 跨 spawn KV 复用量化基准 | `specs/shadow-187...spec.md`「排除范围」 | 四维验收改走指纹稳定 + 命中率既有指标 |
| 命令 hook 派生子代理记录 depth=0 | `shadow-protocol/src/event.rs:428-433` | 合成形态（无归属 origin），非缺口 |
