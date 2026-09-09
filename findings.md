# Findings

> **修复进度**（2026-09-09）：Phase A（188-F1 F2 F3 F4 F10 F11 + 187-F10）已修复并提交（b6e4636），
> Phase B（188-F5 = 187-F4 深度真实嵌套 + 187-F12 单源 + 187-F22 常量 + 188-F14 死回退
> + 188-F13 文档）已修复并提交，Phase C（187-F1 F2 F3 谓词升 protocol 单源 + 落盘过滤
> 下沉 rollout 边界 + 187-F9 前两测试真机制化）已修复，Phase D（187-F5/F6/F15/F26 TUI
> task 卡行机制重做）已修复，Phase E（188-F6 = 187-F7 live 通道 + 187-F8 SubagentStart
> depth/fingerprint + 附录A#1 consolidate 跨 spawn + TUI live 行）已修复，
> Phase F–G（9ec6fff / eb80c95+b173f26）已修复，Phase H（188-F8/F15/F16/F17 +
> 187-F24 测试有效性）、Phase I（187-F17/F17 资产与守卫）已修复（2026-09-09），
> Phase J（187-F14/F16 归因残余，41e7444）已修复——§1 §2 全部 44 条闭环。

## 合约 188 评审修复清单（commit 86c4f3f，2026-09-08 评审）

### 评审元信息

- 评审对象：commit 86c4f3f（合约 188 subagent 并行扇出闭环）相对 HEAD~1 的 crates/ 全部改动（13 文件，+1697/−1499，其中 findings/progress/task_plan 为规划文件清理）。
- 评审方式：双 finder 扇出（正确性角度 A 逐行 / B 删除行为审计 / C 跨文件追踪 + 质量/规约角度 reuse / simplification / efficiency / altitude / conventions），候选不设上限；主线对全部关键候选逐条人工验证（orchestrator 超时路径、run_gated 记录集时序、child_context_for、config 白名单、spec 188 已定决策原文逐行核对）。
- 验证统计：候选 24（finder 22 + 主线自查 3，去重后）→ 存活 18（CONFIRMED 16 / PLAUSIBLE 2）→ 证伪 6（见附录 A）。
- 关联合约：specs/shadow-188-subagent-parallel-fanout.spec.md（已定决策 22-27 行、场景 135）、specs/shadow-187-subagent-attribution-observability.spec.md（live-forward Rule）。
- 修复轨道（原地修订 188 vs 新建修复合约）待用户定夺，本文件仅记录。

### 总根因（F1–F4 同族）

提交语与 spec 承诺「中断/超时不产生裸 Err、保住 187 完整记录集」，但取消与排队的实际失败路径把 `run_gated` 的局部 events vec 随 future drop 整体丢弃——共享 sink 只在 `run_gated` **正常返回**时经 `sink.extend(produced)` 落地（crates/shadow-core/src/subagent/mod.rs:1034）。四个失败入口共享这一个丢失机制。

---

### 一、取消/排队失败路径丢记录（P0 正确性）

#### F1 [P0|CONFIRMED] 取消传播 drop run_gated future，被中断子零记录，违反 spec 188 已定决策 —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:475（runtime 层 `tokio::select!` 的 `() = cancelled` 臂）+ crates/shadow-core/src/tooling/mod.rs:2183（TaskTool 层 select，同一 flag 的第二竞速入口）。
- 问题：任一 select 获胜都直接 drop `run_gated` future，已产出的全部子生命周期记录（SubagentStart / 子事件 / usage / stop）随局部 events vec 一起丢弃；被中断子不产生任何 SubagentStop。tooling 层 select 在生产接线（wire_runtime_capabilities_tuned 已把同一 flag 经 install_cancel_flag 装进 runtime）下是冗余拷贝，两臂消息恰好同为 "cancelled" 才未暴露差异。
- 失败场景：用户在 interactive 中断一个 4 路扇出回合：每个在飞 spawn 被 select 掐掉，已 push 的 SubagentStart 及子事件只存在于被丢弃的局部 vec，会话 JSONL 零子记录，父只看到 Failed("cancelled")。
- spec 依据：specs/shadow-188-*.spec.md:27「被 abort 子产生 `SubagentStop{ok:false}` + Failed("cancelled")」；:135 场景「4 个子任务全部终止且各产生 SubagentStop{ok:false}」。
- 现测试钉错形态：crates/shadow-core/src/subagent/tests.rs:2788 `test_parent_interrupt_aborts_all_children` 断言 `expect_err` 且每个结果含 "cancelled"——把零记录形态断言为通过。
- 修复方向：取消语义单层化（runtime 独占；删工具层 select 或仅在 flag 未安装的组合下保留）；`Failed("cancelled")` 返回前把已产出记录 flush 进共享 sink（或改为返回 (记录集, Err) 形态由 wrapper 落地）；被取消委托补发 Error + `SubagentStop{ok:false}`；修正 tests.rs:2788 断言为「记录集完整 + Failed("cancelled")」。

#### F2 [P0|CONFIRMED] 生产默认下信号量排队无上限，120s per-call 硬砍丢全部记录 —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:434（`turn_timeout = None` 臂 `gate.acquire_owned().await` 无超时）；硬砍入口 crates/shadow-core/src/tools/orchestrator.rs:282（`timeout(per_call_timeout, tool.run(...))`，task 为 Cancel 行为且非 ask-gated → 适用）；ctx.timeout 默认 = DEFAULT_EXEC_TIMEOUT 120s（shadow-config/src/lib.rs:1351、shadow-core/src/tools/mod.rs:440-443）。
- 问题：`[agent] turn_timeout_secs` 未配置（生产默认）时，runtime 层对排队时长零约束；唯一兜底是编排器对 task 的 per-call ctx.timeout 硬砍 TaskTool future，被砍 spawn 累积的全部子记录随 drop 丢失。
- 失败场景：生产默认一批 8 个 task、并发闸 4，前 4 个子各跑 ~100s：第 5-8 个排队，第 5 路排队 100s 后获准运行，per-call 120s 预算在其运行中途耗尽 → orchestrator drop future → 父只看到 ToolResult{ok:false,"tool timed out"}，会话 JSONL 无任何子记录、许可静默释放——与提交语「不产生裸 Err/保住完整记录集」直接矛盾。
- 修复方向：给 None-turn_timeout 的排队加独立排队上限（或把 ctx.timeout 传入 runtime 作为排队预算），排队超限走 F3 同一条「有记录失败」路径；或 task 的 per-call 超时改为不 drop 记录的协作式取消。

#### F3 [P0|CONFIRMED] 排队超过 turn_timeout 的臂返回裸 Err，零记录 —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:430（`Err(SubagentError::Failed("subagent queued past the turn timeout"))`）。
- 问题：排队超时臂无 start/error/usage/stop 任何记录——排队长于预算恰恰是最需要可观测记录的失败形态，却成为唯一零记录的失败形态。对照：获准后预算耗尽走子循环超时路径有完整记录集（tests.rs:2173 `test_queue_time_counts_toward_timeout` 只覆盖了后者）。
- 失败场景：turn_timeout=200ms、并发 2、5 个各 150ms 的子：第 5 路 acquire 在 200ms 内未获准 → 裸 Err，TaskRunner 映射为 ToolError::Execution，会话里只有一条 task 失败 ToolResult。提交语「不产生裸 Err」对这条未测路径为假。
- 修复方向：排队超时也产出完整记录集（start/error/usage/stop{ok:false}，与获准后超时路径同型）；补测试覆盖该分支。

#### F4 [P0|CONFIRMED] 排队扣减一次性，子循环 per-turn 重新武装超时，max_turns>1 逃逸父 boundary —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:447-456（effective boundary 只在获准时扣减一次）+ mod.rs:701（`for _ in 0..max_turns` 循环）+ crates/shadow-core/src/agent/mod.rs:2285（turn_timeout 包住的是单次 `drive_turn`，每轮 run_turn 重新武装完整额度）。
- 问题：max_turns>1 的子代理总耗时 = 排队 + N×剩余预算，实际不受父 boundary 约束；父自身 whole-turn 超时被迫兜底，整个 tool 段被 drop、全部记录丢失——正是该设计声称要避免的结局。
- 失败场景：自定义 agent max_turns=5、`[agent] turn_timeout_secs=60`：第 5 路 task 排队 55s 后以 effective=5s 获准，每轮 run_turn 各享完整 5s，委托合计 55+25=80s 远超父 60s boundary → 父 whole-turn 超时触发全段丢弃。spec 决策「排队时间计入该委托的 turn_timeout 预算」（specs/shadow-188-*.spec.md:22）对多轮子不成立。
- 修复方向：把「剩余预算」作为整个委托的墙钟（包住 run_child 的 N 轮），而非仅武装首轮 run_turn；或 run_child 循环内逐轮扣减剩余预算。

---

### 二、结构性缺陷与合约承诺未兑现（P0/P1）

#### F5 [P0|CONFIRMED] 子 context 恒无 subagent runner：task 工具对子代理可见却必然失败，max_depth>2 是死旋钮 —— 已修复 2026-09-08(B)

- 修复：真实嵌套落地（用户定夺语义）。`SubagentRuntime` 增 `self_handle: OnceLock<Weak<SubagentRuntime>>`（由 `TaskRunner::at_depth` 唯一包装漏斗安装，Weak 防 Arc 自引用环）；`child_context_for(spec, depth)` 组装子 context 时经 `child_runner_for(depth+1)` 写入 `.subagent` 槽——同 runtime 下一代的真 runner；`child_may_spawn(depth, max_depth) = depth <= max_depth` 成为注册表/指纹/上下文三面共用的唯一准入规则（187-F12 同步闭环）；`attribute_tail` 不再覆写已带 origin 的嵌套记录（spawn 树不坍缩回位置推断）；`test_depth_two_allows_grandchild` 改端到端真 spawn 断言 origin.depth=2，新增 max_depth=3 三代链与嵌套归因存真测试；`depth_allows_spawn` 零调用者删除；CLI 守卫 allowlist 两条 depth 豁免移除（41→39，函数已有真实生产调用者）。

- 位置：crates/shadow-core/src/subagent/mod.rs:313-338（`child_context_for` 从不拷贝 `.subagent` 槽，`ToolContext::new` 默认 None，tools/mod.rs:469）；全仓库唯一写入点是父 context 的 wire_runtime_capabilities_tuned（mod.rs:1325）；子注册表保留 task 的规则在 mod.rs:359（`grandchild_depth <= max_depth`）。
- 问题：depth-1 子的注册表按 child_registry_at_depth 保留 task 工具，但其 context 无 runner，调用必然 `ToolError::SubagentUnavailable`——模型可见工具必然失败；187 的 `test_depth_two_allows_grandchild`（tests.rs:1879）只断言 `depth_allows_spawn` 布尔值，未端到端驱动曾孙代。188 新增的 `[agents] max_depth>2` 校验放行的是结构上永远无效的配置面（fail-startup 纪律放行了一个死旋钮）。
- 失败场景：用户配 `[agents] max_depth = 3`（校验通过、启动不报错）：depth-1 子看得见 task 工具，每次调用即 SubagentUnavailable 失败；默认 max_depth=2 下同样存在（child 见 task 但调不了）。
- 修复方向：child_context_for 克隆父 context 的 subagent runner（Arc），使 depth≤ceiling 的子可真实 spawn 曾孙代；同时定夺 max_depth>2 的语义（支持真实嵌套，或启动时显式拒绝 >2）。

#### F6 [P1|CONFIRMED] spec 188 已定决策的 live 通道（每子独立 mpsc + 父循环 select 转发）完全未实现 —— 已修复 2026-09-09(E)

- 位置：crates/shadow-core/src/subagent/mod.rs 全文无 mpsc/Sender/watch/broadcast（grep 取证）；TaskRunner::run 只在整批结束时 `sink.extend(produced)`（mod.rs:1034）；SubagentRunner trait 面只有 run/drain_events/spec_pairs。
- 问题：子事件只能在整批结束后批量 drain，运行中零可见。spec 188:24 明文「live 通道每子独立 mpsc；父循环 select 多路转发」；spec 187:19-20 的 live-forward Rule（per-spawn mpsc、drain 保留为中断兜底、TUI task 卡 live 进度行）同样落空——187 的 TUI「live 行」实际只在 drain 后渲染。
- 失败场景：一批 4 个各跑 5 分钟的 task：运行期间 TUI task 卡收不到任何数据，整批完成前零进度；188 的 16 个场景测试无一覆盖 live 面，缺口不可见。
- 修复方向：按 spec 187/188 已定决策补 per-spawn mpsc live 通道 + 父循环 select 转发；或正式修订两份 spec 把 live 面降级并同步删除 TUI live 行承诺——二选一，不允许「spec 承诺 + 零实现 + 零测试」并存。

- 修复：回合制 mpsc live 通道（`SubagentRuntime.live_channel`，容量 1024）+ `SubagentRunner::take_live_receiver`（tools 层 trait 扩展，每工具段领走 receiver 即换新通道对，root runner 独占发放防嵌套段误换）；父循环 `execute_tool_calls` 领 receiver 后 pin tool_future 走 biased select：live 臂经 `forward_live_event`（emit_event 锚：bus + hooks + session vec，父侧重编 seq）转发，完成臂 try_recv 收干残余；去重 = `live_forwarded: HashSet<(subagent_id, spawn-local seq)>`（两个 drain 点经 `already_live_forwarded` 精确跳过，未转发键缺席 → 取消中断仍保 188-F1 记录集完整）；runtime 侧 run_gated start/guard、run_child 三处 harvest、finish_gated error/usage/stop 全部 live_send（try_send 失败静默，vec 兜底）；承接测试 test_subagent_events_forwarded_live 改运行中可观测（take receiver 后 spawn 慢子，150ms 窗口内收到 start 且 spawn 未完成），新增父循环级 test_live_forwarding_streams_child_records_mid_segment_without_duplicates（Held provider 因果门：start 在 release 前到达 bus + 回合未完成 + 单份无重复 + 归因保留；两项 mutation 自检均红→绿）。

---

### 三、单源纪律与配置面（P1）

#### F7 [P1|CONFIRMED] 并发/深度默认值双份字面量，config 侧 doc 声称的派生关系不存在 —— 已修复 2026-09-09(G1)

- 修复：core DEFAULT_MAX_DEPTH / DEFAULT_SUBAGENT_CONCURRENCY 改从 shadow_config 派生（exec-timeout 同型先例）；AgentSettings 手写 Default（注释钉死派生 Default 会得 0/0 零许可信号量的陷阱）收敛三处手写字面量 + SDK resolve(None).expect 形态。

- 位置：crates/shadow-config/src/lib.rs:1416（DEFAULT_SUBAGENT_CONCURRENCY=4）、:1419（DEFAULT_MAX_DEPTH=2）与 crates/shadow-core/src/subagent/mod.rs:80、:71 各存一份互不链接的字面量；config 侧注释声称「the shadow-core runtime constant derives from this single definition」为假（core 是独立字面量）。
- 问题：无跨 crate 相等守卫；仓库既有单源方向是反例模式——core 的 DEFAULT_EXEC_TIMEOUT = Duration::from_secs(shadow_config::DEFAULT_EXEC_TIMEOUT_SECS)（tools/mod.rs:440-443，注释明言防漂移）。core 已依赖 shadow-config（Cargo.toml:43），派生无环。另有三处手工拼装 AgentSettings 字面量（subagent/mod.rs:1183-1190、:1281-1288、shadow-sdk/src/harness.rs:123-126）。
- 失败场景：未来把 config 默认并发调 8 而 core 忘改（或反之）：resolve_agent_settings 的文档化默认与 embedder shim（cli_runtime_with_boundary_and_specs:1187 用 core 常量构造 AgentSettings）走向分叉，改任一侧全部编译通过、无守卫拦截——正是 2026-09-01 exec-timeout 评审修掉的事故类别。
- 修复方向：core 常量改为从 shadow_config 派生（exec-timeout 同型先例）；AgentSettings 实现 Default 收敛三处手写字面量（SDK 的 `resolve_agent_settings(None).expect(...)` 一并消失）。

#### F9 [P1|CONFIRMED] interactive 入口 agents 配置错误双打印 —— 已修复 2026-09-09(G1)

- 修复：resolve_agent_settings 臂改 `?`（与同函数 resolve_session_limits 同型），第二处 err_out 删除。

- 位置：crates/shadow-cli/src/interactive.rs:351（build_agent 内 err_out 后 `return Err(e)`）+ 调用方 ：188-190 再 err_out 同一条消息；同函数上一行 ：341 `resolve_session_limits(...)?` 直接用 `?`（与 serve.rs:169 同型），这两个手工臂是异类。
- 失败场景：用户 shadow.toml 写 `[agents] subagent_concurrency = 0` 后启动 interactive：stderr 出现两条相同的 `shadow: agents.subagent_concurrency must be a positive integer, got 0`；run/rpc/serve 三入口均单次打印。
- 修复方向：interactive.rs:348-353 改 `?` 与上一行同型。

#### F14 [P2|CONFIRMED] max_depth 解析臂的死回退承诺静默降级，与自身 fail-startup 契约矛盾 —— 已修复 2026-09-08(B)

- 修复：`unwrap_or(DEFAULT_MAX_DEPTH)` 改 `.expect("guarded above: positive i64 within u32")`——前置 guard 不变式显式化，未来 guard 放宽时开发期 panic 而非运行期静默降级。

- 位置：crates/shadow-config/src/lib.rs:1454（`u32::try_from(*value).unwrap_or(DEFAULT_MAX_DEPTH)`）在前置 guard :1451（`*value > 0 && *value <= i64::from(u32::MAX)`）下不可达；函数 doc :1424-1427 明文「must fail startup, never silently fall back」；对照同函数 concurrency 分支用显式 map_err 报错，两分支纪律不一致。
- 失败场景：当前不可达故无行为错误；一旦未来有人放宽 guard 使 try_from 可失败，越界值将静默取 2 而非 fail-startup——恰是本合约明文要消灭的失败模式。
- 修复方向：改 `.expect("guarded above")`（或 `as u32` + 注释不变式），使越界在开发期 panic 而非运行期静默降级。

---

### 四、测试有效性（P1/P2）

#### F8 [P1|CONFIRMED] 四个名义场景测试空转通过，断言与其名称/注释承诺不符 —— 已修复 2026-09-09(H)（F8a/F8b 真机制化；F8c=backfill 顺带真机制、F8d=panic 改名降级由 sibling_failure 覆盖）

- 位置与问题（crates/shadow-core/src/subagent/tests.rs）：
  - `test_backfill_follows_original_order`（:2302）：尾断言 `slow_found || slow_id.is_some()`（:2397）——slow_id 只要存在任一 SubagentStart 即恒 Some，近乎恒真；通篇未断言回填顺序，且直接 tokio::join! 两个 runner.run、未经 ToolOrchestrator/original_order 槽位（spec 场景要求「工具结果 call_id 对应正确」）。
  - `test_parent_cache_stable_under_fanout`（:2546）：注释承诺「缓存纪律 >=99% 成立」，函数体只对既有 helper `result_message("child summary")` 断言 shape，零 fanout 零命中率度量。
  - `test_sibling_panic_isolated`（:2662）：用干净 EchoProvider 跑三个正常子、断言全 ok——没有任何 panic 注入，orchestrator 的 panicked_outcome 回填路径未被触达。
  - `test_orchestrator_parallel_limit_unchanged`（:2955）：只重读本次 diff 自己改的 `is_concurrency_safe` 布尔标志，未跑任何 orchestrator 分段。
- 失败场景：未来破坏 original_order 回填 / 缓存纪律 / panic 隔离 / 并行分段任一保证时四个测试全部保持绿色——违反 CLAUDE.md 测试纪律「Essence of testing is to reveal hidden defects...never compromise your judgment just to get a green across the board」；且正是这些空转测试掩盖了 F1-F3 的取消记录丢失缺陷。
- 修复方向：四个测试改为真机制断言（回填经 orchestrator 断言 call_id↔结果对应与声明序；panic 用会炸的 provider 真触发回填；缓存测真命中率/前缀指纹；parallel-limit 驱动真 orchestrator 分段）——或改名降级为冒烟并补真场景。
- 修复：`test_parent_cache_stable_under_fanout` 重写为真请求字节度量——真父 AgentLoop 驱动 2-task 扇出 + 后续回合，CapturingParent/CapturingProvider 双捕获面记录全部请求体；三组字节断言（①后续请求对扇出回合尾相的消息数组逐条字节恒等=前缀稳定本体；②回合间 append set 恰=收尾 assistant 文本+新 prompt、fanout 相位间 append 恰=两条按声明序的 capped tool result；③两个并发子请求共享字节恒等前缀且各自只带自己的 payload 无串线）。mutation 自检 M2（回合头注入杂散消息破坏前缀）→红→恢复绿。`test_orchestrator_parallel_limit_unchanged` 重写为真 orchestrator 分段驱动——8 调用批（6 static+2 task）经 `ToolOrchestrator::execute`，两 task 子经会合计数器（in-flight 双双驻留 provider）证 task 并入并行段非 barrier（max_seen==2）；mutation 自检 M1（task is_concurrency_safe 破坏为 false）→红→恢复绿。另：`test_backfill_follows_original_order` 尾断言 `slow_found || slow_id.is_some()` 恒真形态顺带收敛为「按 origin 流文本拼出 SLOW-RESULT」单断言（H 类甄别时发现其 Phase 前状态已部分真机制化）。

#### F15 [P2|CONFIRMED] resolve_agent_settings 的单元测试住错 crate —— 已修复 2026-09-09(H)

- 位置：crates/shadow-cli/src/run.rs:4106（`test_agent_settings_resolve_wiring`）；解析器本体在 crates/shadow-config/src/lib.rs:1433。该 crate 既有惯例是解析器测试随解析器住在 lib.rs 的 mod tests（resolve_tool_limits 等），新解析器成为唯一测试住在外部 crate 的解析器。
- 失败场景：shadow-config 自身回归网对新解析器零覆盖，未来在该 crate 内重构时行为契约测试不可见；shadow-cli run.rs（已 7000+ 行）为外部 crate 的单元再膨胀。
- 修复方向：测试本体移入 shadow-config lib.rs tests 模块，与 resolve_tool_limits 的测试并列。
- 修复：测试本体从 shadow-cli/run.rs:4106 移入 shadow-config lib.rs tests（与 resolve_tool_limits 四测试并列），用 crate 内既有 `loader_with`/`temp_root`/`write_toml` helper，拆为 defaults+overrides 与 mistyped-fails-startup 两测试。

#### F16 [P2|CONFIRMED] TimedReplyProvider.fail_message 死字段 + 8 份 Provider 模板复制 —— 已修复 2026-09-09(H)（实测 19 份 CAP）

- 位置：crates/shadow-core/src/subagent/tests.rs:1999（字段）、:2008（唯一构造器 slow() 硬编码 None）、:2036-2041（永不触达的失败分支）；同批新增 MiddleFailProvider/MarkerFailProvider 各自内联重写按 prompt 失败逻辑；本批 8 个新 Provider 共复制 8 份相同的 `static CAP: OnceLock<ProviderCapability>` 模板。
- 失败场景：读者误以为该 provider 已覆盖失败场景，实际测试被迫另写两个完整 Provider impl（各 30+ 行）。
- 修复方向：删 fail_message 或接通；8 份 capability 模板收敛为一个 `fn deepseek_cap()` helper（约省 60 行）。
- 修复：`fail_message` 死字段删除（连同永不触达的失败分支——子失败场景由按 prompt 键控的 MiddleFail/MarkerFail provider 覆盖，同文件测试注释已钉「call-order 计数器在并发下有竞态」的教训）；19 份（取证实数，台账写 8 份）`static CAP: OnceLock` 模板收敛为文件级 `fn deepseek_cap() -> &'static ProviderCapability` 单源。

#### F17 [P2|PLAUSIBLE] 两个新增测试墙钟余量过紧，CI 假红风险 —— 已修复 2026-09-09(H)

- 位置：crates/shadow-core/src/subagent/tests.rs:2129（`test_fanout_four_concurrent` 以 4×200ms 子代理断言 elapsed < 550ms，2.75 倍余量）；:2196-2199（`test_queue_time_counts_toward_timeout` 首批子各跑 150ms 却只给 200ms 总预算，50ms 余量，稍慢即 `first.is_ok()` 翻转）。
- 失败场景：共享 CI / 高负载机器上被调度抖动击穿——测的是机器速度而非排队语义。项目已有「墙钟断言须留足余量或改结构性观测」的教训（tmux 实机调试档案多例）。
- 修复方向：放宽余量（如 150ms 子延迟配 ≥800ms 预算）或改结构性观测（MAX_SEEN/事件序）。
- 修复：`test_fanout_four_concurrent` 预算 550→650ms（对 200ms/子 = 3.25x 余量；串行面 ≥800ms 恒不能通过，判别力保留；台账建议的 800ms 数字恰使串行面可通过=判别力归零，未采纳）。`test_queue_time_counts_toward_timeout` 重设计为「扣减语义为决定变量」：2 闸 + 首波 400ms（hold 住两路）+ w3 300ms + 预算 600ms——有扣减则 w3 获准时仅剩 ~200ms<300ms 超时，无扣减则 600ms>300ms 通过；provider 改按 prompt 键控延迟（并发确定性），三向余量均 ≥1.5x；mutation 自检 M4（删扣减 `admission.map(...)`→`admission`）→红（w3 以 ok:true 完成被断言抓住）→恢复绿。注：Phase E 前形态的 150/200 数字 50ms 余量确属过紧，台账成立。

---

### 五、复用/简化/文档（P2/P3）

#### F10 [P2|CONFIRMED] 取消轮询 future 三处复制且延迟语义已分叉 —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:464-471 与 crates/shadow-core/src/tooling/mod.rs:2176-2179（本 diff 新增两份，10ms `tokio::time::sleep` 循环）；既有审批 gate 轮询（tooling/mod.rs:3125 区，50ms `interval` + MissedTickBehavior::Delay）——同一「轮询 Arc<AtomicBool> 直到翻转」的 future 三份独立实现。
- 失败场景：任何取消轮询修复（如改 tokio::sync::Notify 消除轮询与丢失唤醒）必须在三处同步落地，漏一处即行为漂移。
- 修复方向：抽 `cancel_waiter(flag) -> impl Future` 单源三处（或统一改 Notify），统一轮询周期语义。

#### F11 [P2|CONFIRMED] cli_runtime_tuned 的 cancel_flag 参数全仓库零调用方传 Some（死代码） —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:1208（第 7 参 `cancel_flag: Option<Arc<AtomicBool>>`）；两个生产调用方 ：1180（shim）、:1315（wire）均传 None，Some 分支 ：1217-1219 从未执行且无测试覆盖该入口形态；实际接线走 wire_runtime_capabilities_tuned 构造后 install_cancel_flag 的另一条通道。
- 失败场景：「FULL production assembly point」签名被永不启用的参数加宽，两条取消接线通道并存、其中一条的参数永不生效，后续维护者需同时读两处才能推理中断行为。
- 修复方向：删参让调用方经 with_cancel_flag（与测试同路径）；或让 wire 形态真正用它、消灭 install 后补装（与 F1/F10 的取消单层化一并处理）。

#### F12 [P2|CONFIRMED] agents_listing_layer 文档仍指向已降级的 embedder shim —— 已修复 2026-09-09(G1)

- 修复：doc 改指 wire_runtime_capabilities_tuned，并注明 embedder shim 忽略 shadow.toml 非生产装配点。

- 位置：crates/shadow-cli/src/run.rs:2314-2316：doc 把 `wire_runtime_capabilities_with_boundary_and_specs` 指为装配单源，而本次 diff 已把它降级为忽略 shadow.toml 的 embedder shim，生产装配单源是 _tuned 形态。
- 失败场景：该函数自称 One source of truth：读者顺此引用走到旧形态会得出「agent settings 不影响清单」的错误结论；本次 diff 更新了 invariant_guards 的切片 needle 却漏了这处引用同一函数名的正文。
- 修复方向：doc 更新为指向 wire_runtime_capabilities_tuned。

#### F13 [P2|CONFIRMED] 模块级文档仍宣称串行 v1，与已实现的并行扇出矛盾 —— 已修复 2026-09-08(B)

- 修复：模块头改为并发扇出 + 深度嵌套 + 「run 是唯一 spawn 入口」的如实表述；`test_no_parallel_fanout` 注释同步（保留 run 单入口断言，前提表述更新为 188 语义）。

- 位置：crates/shadow-core/src/subagent/mod.rs:6（「v1 spawns one child at a time; there is no parallel fan-out path」）；tests.rs:912-924 `test_no_parallel_fanout` 的同名前提同样陈旧（其 `methods == ["run"]` 断言是字面量自比恒真）。
- 失败场景：读 crate 自述或据此生成审计的开发者会得出运行时为串行的错误结论；提交声称「026 v1 串行边界由用户推翻」但两处串行表述未同步更新。
- 修复方向：同步更新模块 doc 与该测试的注释/断言（保留「run 是唯一 spawn 入口」的事实表述即可）。

#### F18 [P3|PLAUSIBLE] gate 的 OnceLock 惰性物化引入「首 spawn 钉死并发数」运行期陷阱 —— 已修复 2026-09-09(G1)

- 修复：结构性根除——gate 改 Arc<Semaphore> 构造即物化（Semaphore::new 同步，无需 async builder）；with_subagent_concurrency 整体替换信号量（后调者生效=普通 builder 语义），「首 spawn 钉死并发」时序规则连同其双闸防御注释一并消失；subagent_concurrency 字段删除（ permit 数单源）；新测试 test_gate_override_applies_after_first_spawn 钉首 spawn 后 override 仍生效。

- 位置：crates/shadow-core/src/subagent/mod.rs:181（OnceLock 字段）+ :243-246 与 :171-175（两段注释专门解释 override 时序规则）+ :437-439（get_or_init）。
- 问题：tokio Semaphore::new 是同步函数，OnceLock + subagent_concurrency 双字段可由装配终点一次性物化的单个 Arc<Semaphore> 字段替代；「override 只在首次 spawn 前生效」是需要文档明文警告的隐式时序规则，在首次 spawn 之后调用 with_subagent_concurrency 得不到任何错误或警告。
- 修复方向：把信号量物化点从「首 spawn」移到装配终点（builder 链后由 TaskRunner 构造时物化），使该类陷阱整体消失（需评估 Arc 替换双闸风险的防御理由）。

---

### 附录 A：已证伪候选（评审留痕）

1. SDK harness 的 `resolve_agent_settings(None).expect(...)` —— None 路径直接返回 Ok，不可失败，非缺陷（其 Result+expect 形态随 F7 修复一并收敛）。
2. `Config::get("agents.subagent_concurrency")` 点路径语义 —— get_path 支持点路径分段读取（shadow-config/src/lib.rs:225-229），非缺陷。
3. 安全键白名单剥掉 `[agents]` 层导致 fail-startup 校验不可达 —— merge_layer（shadow-config/src/lib.rs:667-696）只对 Project / Local(untrusted) 层 strip_security_keys，且 `[agents]` 非安全键，校验可达，非缺陷。
4. 并行完成序打乱父流 seq —— drain 站点由父统一 `event.seq = next_seq(events)`（shadow-core/src/agent/mod.rs:3060-3065），非缺陷。
5. 排队预算 saturating_sub 下溢 —— 已用 saturating_sub + MIN_RUN_GRACE 下限，无 usize 下溢（预算语义问题归 F4，非溢出）。
6. cancel_flag OnceLock 安装竞态 —— wiring 在 AgentLoop 构造后、首 spawn 前单次执行，Later-set 为 no-op，无竞态，非缺陷。

---

---

## 合约 187 评审修复清单（commit 08f43fd，2026-09-08 评审）

### 评审元信息

- 评审对象：commit 08f43fde7bb82759168d8843938f20a2f583d16e（合约 187 subagent 归因与可观测闭环 + 188 合约前置）相对父提交 cea97da 的全部改动（31 文件，+2252/−221）。
- 评审方式：双 finder 扇出（正确性 A 逐行 / B 删除行为审计 / C 跨文件追踪 + 质量 reuse / simplification / efficiency / altitude / conventions 五角度），候选不设上限；主线对全部候选逐条物证验证。
- 验证统计：候选约 40（finder 36 + 主线自查）→ 去重 28 → 存活 27（CONFIRMED 25 / PLAUSIBLE 2）→ 证伪 1（附录 A）。
- 行号说明：工作树 HEAD 已是 86c4f3f，同文件行号有漂移；**本文行号一律为 `git show 08f43fd:<path>` 快照行号**。
- 关联合约：specs/shadow-187-subagent-attribution-observability.spec.md（已定决策 19/20/25 行）、specs/shadow-188-subagent-parallel-fanout.spec.md。
- 与 188 清单的同族关系：本节 F4 = 188 清单 F5（深度死接线同一缺陷）；本节 F10 与 188 清单 F1–F4 同根（取消/失败路径丢记录集）；本节 F7 与 188 清单 F6 同型（live 通道未实现）。修复时应合并设计一次闭环。
- 修复轨道（原地修订 187 vs 新建修复合约）待用户定夺，本文件仅记录。

### 总根因（F1–F3 与 F4 两条主线）

1. **摘要落盘承诺单路径成立**（F1–F3 同族）：`persists_mid_turn` 只装在 interactive 的 mid-turn 两个 push 站点——既不 gate seq 分配（F1），也不 gate 回合尾落盘（F2），更不在 run/rpc/server 三入口存在（F3）。同一份 spec 承诺在四个入口产生四种盘面，而 mid-turn 路径本身因 seq 缺口整体失效。
2. **深度守卫作用在不可达路径上**（F4）：`child_registry_at_depth` 按 depth 过滤 task 工具，但子 context 恒无 subagent runner、`at_depth` 生产零调用（allowlist 豁免自认）——守卫的整个作用域在生产中不存在，max_depth 是死旋钮。

---

### 一、摘要落盘承诺双向失效（P0 正确性）

#### F1 [P0|CONFIRMED] persists_mid_turn 排除子事件制造 seq 缺口，LiveTurnFlusher 连续性断裂，mid-turn 落盘颗粒无收 —— 已修复 2026-09-08(C)

- 位置：crates/shadow-cli/src/interactive.rs:1068（`persists_mid_turn` 定义）、:2803/:2825（两个 gated push 站点）；机制在 :1090（`LiveTurnFlusher::push` 要求 `seq == next_seq` 否则 park 进 `skipped`）。
- 问题：谓词只 gate 了 `flusher.push`，不 gate seq 分配。子代理回合中第一个被排除的子 payload 事件（seq=k+1）不 push，`next_seq` 停在 k+1，其后到达的**所有**事件（父 delta、SubagentUsage、SubagentStop）全部 `seq != next_seq` park 进 skipped——mid-turn 流式落盘对任何含子代理 payload 的回合整体失效。
- 失败场景：子代理运行 60s 持续产出 delta（常见路径）：崩溃时盘上只有缺口之前的数行，155「崩溃至多丢一个 throttle 窗口」的承诺对含子代理回合退化为「丢整个委派记录集」；`tail -f` 会话文件全程无增量。
- 修复方向：`persists_mid_turn` 不该用「跳过 push」表达——要么被排除事件照常 push、在 `take_batch`/closed_run_prefix 层过滤，要么 flusher 接受稀疏 seq（按序聚合非连续可落前缀）。

#### F2 [P0|CONFIRMED] interactive 回合尾 persist_turn_tail 无谓词过滤，mid-turn 排除的子 payload 全部补写回 JSONL —— 已修复 2026-09-08(C)

- 位置：crates/shadow-cli/src/interactive.rs:927（`persist_turn_tail`，仅 `seq > cursor` 过滤，无 kind/origin 判定）+ :2595/:2659（完成/失败臂调用）；对照 :2803 的 mid-turn 站点有谓词。
- 问题：F1 使 cursor 停在首个子事件之前的缺口处，回合正常完成时 tail = 缺口之后全部事件——包括 mid-turn 被刻意排除的子 TextDelta/ToolCall/ToolResult。`persists_mid_turn` 的排除在回合尾被整体撤销，「子 delta 不入盘」每回合都被违反（consolidate 后以子归属的 AssistantText/ReasoningText 块落盘）。
- 失败场景：任何含子代理的回合正常完成：会话 JSONL 出现该子全部 payload 行，与 spec 187 第 20 行「落盘策略=摘要落盘」及禁止做「不把子代理逐 delta 进度写入会话 JSONL」直接矛盾；崩溃窗口承诺与实际盘面不一致。
- 修复方向：tail 落盘与 mid-turn 共用同一谓词单源（见 F3）；或明确放弃摘要落盘并修订 spec。

#### F3 [P0|CONFIRMED] run 模式零过滤落盘全量事件 + 谓词私有于 interactive：摘要落盘只在单入口成立 —— 已修复 2026-09-08(C)

- 位置：crates/shadow-cli/src/run.rs:2378（`persist_terminal_events` 直写 `agent.last_events()`）、:2657（`append_batch(sid, &events)` 无任何过滤）；rpc/server 面同样无谓词（grep 取证）；谓词本体在 interactive.rs:1068 私有函数。
- 问题：同一份 spec 承诺在多种传输下产生不同盘面；「摘要落盘」是会话词汇级持久化策略，却以 CLI 私有函数存在——protocol 已有 `min_session_version()` / `is_audit_event()` / `type_name()` 三个集中式 per-kind 单点 match 先例，落盘判定是缺位的第四个。
- 失败场景：`shadow run` 模式跑一次带子代理的回合：JSONL 全量子 payload 入盘，CC progress 链分叉事故（spec 立项引用的同类风险）在 run 模式原样暴露；多入口行为漂移无守卫。
- 修复方向：谓词升为 `EventKind::persists_mid_turn()`（shadow-protocol 单点方法），run/rpc/server/interactive 四入口统一走它；落盘过滤下沉到 rollout 追加边界更佳。

---

### 二、深度守卫死接线（P0 结构性）

#### F4 [P0|CONFIRMED] max_depth 是死旋钮：子 context 恒无 subagent runner，at_depth 生产零调用，task 工具可见即失败 —— 已修复 2026-09-08(B)

- 修复：与 188 清单 F5 同一缺陷合并处置，真实嵌套一次闭环（见 188-F5 修复记录）。`TaskRunner::at_depth` 现经 `child_runner_for` 在生产路径真实可达（子 context 组装），两条 ZERO_CALLER_ALLOWLIST 豁免移除。

- 位置：crates/shadow-core/src/subagent/mod.rs:243（`child_context_for` 不拷贝 `.subagent` 槽）、:778（`TaskRunner::at_depth` 全仓库零生产调用者）；crates/shadow-cli/tests/invariant_guards.rs:708（两条 ZERO_CALLER_ALLOWLIST 豁免自认零调用）；:285（`child_registry_at_depth` 按 `depth+1 <= max_depth` 保留 task）。
- 问题：depth-1 子的注册表按规则保留 `task` 工具，但其 `ToolContext.subagent` 为 None，调用即 `ToolError::SubagentUnavailable`（tooling/mod.rs:2169）——模型可见工具必然失败；`at_depth`/`child_registry_at_depth` 的 depth>1 分支在生产不可达，深度守卫作用在死路上。
- 失败场景：默认 max_depth=2 下子代理尝试委派：注册表看得见 task、一调即失败（模型反复重试浪费轮次）；配置 max_depth=3 校验通过但运行期深度恒为 1，守卫从未真正拦截过任何东西。
- 修复方向：child_context_for 装配 depth 传递的 runner（真嵌套），或启动时拒绝 max_depth>2 并从子注册表移除 task（真过滤）——二选一，消灭「可见即失败 + 零调用豁免」并存态（与 188 清单 F5 同一缺陷，合并处置）。

---

### 三、TUI live 行三重缺陷（P1）

#### F5 [P1|CONFIRMED] 测量/绘制分叉：block_rows 喂真行、tool_card_lines 恒喂空表，高度虚高且违反 140 单源纪律 —— 已修复 2026-09-08(D)

- 修复：行挂卡后分叉在类型上不可表达——`tool_card_row_texts(card, width)` 的行面直接读卡自身 `subagent_rows()`，draw（`tool_card_lines`）与测量（`block_rows` Tool 臂）共用同一行集合，`&[]` 常量与旁表参数整体删除；新增 `test_measure_equals_drawn_with_live_subagent_rows` 按 185 CJK parity 同型断言（block_rows == Paragraph.line_count，宽度 24/40/80 三档），mutation 自检（draw 路径 truncate 行集合）→ 该测试红 → 恢复绿。

- 位置：crates/shadow-tui/src/render/mod.rs:3250（唯一 draw 路径 `tool_card_lines` 恒传 `&[]`）对照 :2198（`block_rows` Tool 臂喂全部 `subagent_rows`）。
- 问题：task 卡测得行数 > 绘制行数：视口按虚高切片——滚动定位跳行、视口底部真实内容被裁剪、出现空白带；`tool_card_row_texts` 文档自述「the same row texts feed the styled renderer and the wrap estimator, so the two cannot drift」被本次改动静默打破（golden 测试全传 `&[]` 故全绿，缺口不可见）。
- 失败场景：任一子代理存活期间（含回合尾残留行）：follow 模式 max_scroll 偏移错位，底部一行内容永远滚不上来；TestBackend 断言「绘制行数 vs block_rows 返回值」可直接证伪。
- 修复方向：draw 路径与测量路径共用同一行集合（行挂进卡片自身即自然收敛，见 F6）。

#### F6 [P1|CONFIRMED] subagent_rows 全局旁表只增不减且注入每一张 task 卡：历史卡累积他者行、错卡归属、O(历史卡×行数) 失效面 —— 已修复 2026-09-08(D)

- 修复：`SubagentRow` 挂进 `ToolCard.subagent_rows: Option<Box<Vec<SubagentRow>>>`（行与卡同生命周期，卡逐出行消亡——只增不减机制性消除；box 保持 Tool 变体尺寸在 185 large-variant 纪律内，带理由 `#[expect(clippy::box_collection)]`）。绑定规则：start 时 FIFO 落到最老 pending（无 result）task 卡——并行批次按派发序绑定；stop/usage 经 `fold_subagent_row` 按 subagent_id 跨卡寻址且只 invalidate 持有行那张卡（185 定点失效）；全局 `Model.subagent_rows` 旁表与全块扫描 `invalidate_task_card_heights` 删除。测试：FIFO 绑定/历史卡零累积/定点失效/unknown 归档四面覆盖；185 结构守卫列扩展三站点。

- 位置：crates/shadow-tui/src/render/mod.rs:1875（insert，全文件无 remove/clear/retain——grep 取证）、:2198（每个 Tool 块测量时 clone 全部行 label）、:1283/:1326（每张卡渲染全部行）。
- 问题：行与卡无绑定关系：第 N 次 task 调用时，前 N−1 张已完成历史卡每张都渲染 N 行（⏳/✓ 混排、全部指向别的委派）；每次 start/stop/usage 全块扫描 invalidate 所有 task 卡高度；测量路径每帧 M 卡×N 行 String 堆分配。
- 失败场景：长会话第 10 次委派：9 张历史 task 卡各多出 10 行错卡行，历史视口回滚大面积重排，185 的 O(视口) CPU 红线在测量面退化为 O(历史卡×行数)；操作者无法分辨哪行属于哪次调用。
- 修复方向：行挂进对应 task 卡自身状态（arguments/result 同级），per-card 失效复用 185 BlockHeight 定点机制；行随 ToolResult 落地归档为卡内静态行。

#### F7 [P1|CONFIRMED] live 通道未实现：事件仍为完成后批量 drain，TUI「live 行」实际不 live，承接测试名义化 —— 已修复 2026-09-09(E)

- 位置：spec 已定决策 specs/shadow-187-*.spec.md:19（「每 spawn 持 mpsc::Sender，子循环事件产出即 send」）——crates/shadow-core/src/subagent/mod.rs 全文无 mpsc/Sender/watch（grep 取证），事件仍走批量 `sink.extend`；承接测试 subagent/tests.rs:1934（`test_subagent_events_forwarded_live`）在 `runner.run()` 完成返回后断言顺序，运行中不可观测这一点无法使其失败。
- 问题：spec 核心意图（运行中可见）未兑现：一批多个各跑数分钟的 task，运行期间 TUI 零进度，整批完成后行一次性出现即折叠；spec 138 场景承诺的行内容「grep 与 elapsed 计时且随 live 事件刷新」的字段（elapsed、最近动作、tokens live 面）在 `SubagentRow` 结构中根本不存在（label 为 start 时定格的 name+desc）。
- 失败场景：用户看着 ⏳ 行数分钟无任何变化后瞬间消失——「live」承诺与单路径现实的差分；188 并行扇出落地后该缺口被进一步放大（多路并发运行中零可见）。
- 修复方向：按 spec 补 per-spawn mpsc live 通道 + 父循环转发；或正式修订 spec 把 live 面降级、删 TUI 行或改名「完成后折叠行」——不允许「spec 承诺 + 零实现 + 名义测试」并存（与 188 清单 F6 同型）。

- 修复：live 通道与父循环转发随 188-F6 一次闭环（同型同修）；TUI live 面同步补齐——`SubagentRow` 增 `started_at`（start 记录 ts，elapsed 渲染期事件驱动推导，零墙钟读取零周期 tick）/`last_action`（origin-bearing 子 ToolCall 工具名）/`tokens_live`（origin-bearing 子 TurnUsage 累计）三字段；TUI `apply` 增 origin 分派：子 payload（TextDelta/ToolCall/ToolResult/TurnUsage 等）路由进 owning row 的 live face，不再污染父时间线 pending_text/页脚 usage（无 owning row 的 usage 降级为 notice）；running face 渲染 `label · elapsed · 最近动作 · tokens`（spec 187:24 承诺字段齐）；live 事件经 fold_subagent_row 逐卡 invalidate（185 缓存机制不变）。

---

### 四、spec 承诺 vs 实现（P1）

#### F8 [P1|CONFIRMED] SubagentStart 未按 spec 增加 depth/fingerprint 字段，指纹对外零暴露、可验证性为零 —— 已修复 2026-09-09(E)

- 位置：specs/shadow-187-*.spec.md:25（「SubagentStart 字段扩展：增 depth、fingerprint（旧字段不变，additive）」）对照 crates/shadow-protocol/src/event.rs:191（`SubagentStart{agent_name, subagent_id}` 两字段原形未动）；指纹本体是 mod.rs:164 的进程内 `Mutex<BTreeMap<String,u64>>`。
- 问题：depth 只进 origin、fingerprint 只进私有 map（重启即失）：「同名同指纹=首回合字节稳定」失去验证载体——JSONL/audit/TUI 都拿不到两次 spawn 的指纹值，SubagentCacheGuard 只在漂移瞬间出现、稳定态不可见；wire v11 schema 与 spec 承诺不符。
- 失败场景：操作者想验证 spec 场景 `test_fingerprint_stable_same_session` 的验收本体（两次 spawn 指纹相同）：盘上无任何指纹可比对；配套 shipped 测试实际断言的是 guard 事件缺席（见 F9）。
- 修复方向：补 SubagentStart 的 additive 字段（depth/fingerprint，需定夺与 origin 的重复面）；或修订 spec 删字段承诺。

- 修复：`SubagentStart` 补 `depth: u32` / `fingerprint: u64`（`#[serde(default)]`，v11 内补不升 v12——Event 无 deny_unknown_fields，旧 reader 忽略未知键即附录 A#2 已证，kind 本身 min_session_version 走默认臂不升）；depth 与 origin.depth 同值、fingerprint 与 run_gated 哈希同值（对外暴露 JSONL 可比对）；depth=0/fingerprint=0 钉为 hook synthetic「未知」面（agent/mod.rs hook 表构造点）；serde 单测钉 roundtrip + legacy 缺字段读取默认值两向兼容；audit 投影 summary 增 depth= 与 fp= 面。

#### F9 [P1|CONFIRMED] 四个名义场景测试空转：断言与名称/承诺相反或恒真 —— 全部闭环（前两个 2026-09-08(C) 真机制断言；test_depth_two_allows_grandchild 归 Phase B 端到端真 spawn；test_fingerprint_drift_warns 归 Phase F 真漂移注入+基线锚定断言，Phase H 甄别确认无需再动）

- 位置与问题（均在 crates/shadow-core/src/subagent/tests.rs，本 commit 新增）：
  - `test_session_log_summary_only`（:1810）：唯一断言 `assert!(summary_kinds.iter().all(|k| !k.is_empty()))`——对四个字面量字符串判非空，恒真；`let _ = runtime` 丢弃被测对象。
  - `test_interrupt_harvests_partial_subagent_events`（:1794）：零断言，结果双 `let _ =` 丢弃；spec「父中断收割子已产出事件」的收割面实际不存在（见 F10）。
  - `test_depth_two_allows_grandchild`（:1868）：断言 `depth_allows_spawn(DEFAULT_MAX_DEPTH)` 即常量 `2 > 1`，未 spawn 任何孙代。
  - `test_fingerprint_drift_warns`（:1887）：名为「漂移告警」，实断言其反面——事件集中**不存在** guard（全程无漂移注入）。
- 失败场景：未来破坏中断收割 / 摘要落盘 / 深度守卫 / 漂移告警任一保证时四个测试保持绿色；正是这些空转测试掩盖了 F7/F8/F10 的承诺缺口。违反用户级 CLAUDE.md「Essence of testing is to reveal hidden defects…never compromise your judgment just to get a green」与项目 040 反同义反复纪律。
- 修复方向：四测试改为真机制断言（真注入取消/漂移/孙代 spawn，断言盘面产物），或删除场景让缺口显形——不可「场景通过、零覆盖」并存。

#### F10 [P1|CONFIRMED] 子回合 Cancelled 臂直接 return，不收割 child.last_events()，中断丢已产出事件 —— 已修复 2026-09-08(A)

- 位置：crates/shadow-core/src/subagent/mod.rs:584（`Err(LoopError::Cancelled) => return Err(SubagentError::Failed("subagent cancelled"))`）；对照同函数 EmptyResponse 臂（:590 区）有 `child.last_events()` 收割 + cap + 归因打标全套。
- 问题：子代理运行 N 回合后被取消：events 只有 Start + Error + Usage + Stop(ok=false)，前 N 回合已流出的 TextDelta/ToolCall/ToolResult 全部丢弃——spec「父中断收割子已产出事件」由 F9 的空转测试掩护，实现缺失。
- 失败场景：用户中断一个已跑 10 回合产出大量工具结果的委派：盘上零 payload 记录，operator「看到中断前发生了什么」的承诺落空。
- 修复方向：Cancelled 臂复用 EmptyResponse 臂的收割路径（last_events + cap_events + origin 打标）后返回「记录集 + 失败」形态——与 188 清单 F1–F4（取消丢记录集家族）同根，修复须合并设计一次闭环。

---

### 五、指纹机制正确性（P1/P2）

#### F11 [P1|CONFIRMED] 指纹原料三盲区：spec allow/deny 交集、agent 定义正文、深度相对规则均不入哈希 —— 已修复 2026-09-09(F)

- 修复：用户定夺方向 B（兑现 spec 原承诺，非缩窄）。三面接线：`SubagentSpec` 增 `system_prompt: Option<String>` 桥接 `AgentDefinition.initial_prompt`（018 字段首次接线）；`compose_child_prefix` 单源 = `compose_system_prompt(Bundled, 定义正文为 user-instructions 层, registry_tool_pairs(child_registry_at_depth))` —— 材料与子首回合前缀为**同一字节**（cannot-disagree 由组装单源结构性成立），spec.allow/deny 交集、定义正文、baseline、深度过滤全部入哈希；`run_child` 经 `set_system_prompt(composed_prefix)` 安装。空子注册表组合 Err 降级为 raw 正文（ceiling 下无 task 的合法形态）。指纹=fnv1a(组合前缀)，测试 test_fingerprint_material_is_child_composed_prefix 钉材料内容（正文入料/allow 工具入料/deny 工具不入料/指纹==fnv1a(材料)）；mutation 自检：材料剥离→红。spec 187 Rule 先行修订（组合前缀场景新增）。

- 位置：crates/shadow-core/src/subagent/mod.rs:454（`child_prefix_fingerprint`：材料 = `"subagent-prefix"` + spec.name + 工具表 name/description，仅此三项）。
- 问题：子前缀真正变化的多数来源不进指纹——同名 agent 的 .md 定义热改、allow/deny 列表调整、baseline prompt 变化都改变子首回合真实前缀字节，指纹不变 → cache_guard 漏报（正是该机制要抓的场景）；反之两个同名不同限权的 spec 指纹相同。
- 失败场景：会话中途热改 reviewer agent 定义：子首回合必 miss 而指纹不变，零告警——缓存纪律第一法则的观测哨在最重要的漂移源上失明。
- 修复方向：材料改为「子实际组合前缀」的规范序列化（与 prompt 组装单源同源），或明确缩窄 spec 承诺为「工具表漂移检测」。

#### F12 [P2|CONFIRMED] depth_allows_spawn 是深度无关常量，与注册表的深度相对规则编码分叉 —— 已修复 2026-09-08(B)

- 修复：单源 `pub fn child_may_spawn(depth, max_depth) = depth <= max_depth`（参数=拟 spawn 那一代自己的深度）；注册表（`depth+1` 提问）、指纹（`depth+1` 提问且材料携带 spawn 自身深度）与 `child_runner_for` 三面同调；`depth_allows_spawn` 零调用者删除。

- 位置：crates/shadow-core/src/subagent/mod.rs:882（`depth_allows_spawn(max_depth) = max_depth > 1`，depth 参数缺席）对照 :288（`grandchild_depth <= self.max_depth`）；指纹路径用前者（:462）、注册表路径用后者。
- 问题：max_depth=2 时 depth-2 spawn：注册表滤掉 task 而指纹仍计入 → 指纹覆盖子前缀不存在的工具；max_depth=1 时反向。同一「允许 spawn」规则两处编码，违背函数文档「prompt listing and fingerprint cannot disagree」。
- 失败场景：任何非默认 ceiling 配置下，指纹≠子实际前缀，漂移判定在该维度产生假阴/假阳；未来 per-spec 深度扩展时两处必须同步改、无守卫。
- 修复方向：单源为一个 `fn child_may_spawn(depth, max_depth) -> bool`，注册表与指纹同调。

#### F13 [P2|CONFIRMED] fingerprints 死快照（`let _ = fingerprints`）+ insert 即覆盖的并发抹除 —— 已修复 2026-09-09(F)

- 修复：`entry().or_insert(fingerprint)` 基线锚定（首个同名 spawn 设基线，后续同名只比较不覆盖——第三、第四个同名 spawn 永远对会话原始基线比较，188 扇出后写者抹除基线机制性消除）；`slot.clone()` 全表快照与 `let _ = fingerprints` 死变量删除。测试改真漂移驱动（registry 中途注册新工具=contract 186 真实可达漂移源；第二/第三次 spawn 均对同一基线告警）；mutation 自检：insert-and-replace 缺陷形态复刻→红→恢复→绿。

- 位置：crates/shadow-core/src/subagent/mod.rs:353-366（锁内 `slot.clone()` 快照）、:445（`let _ = fingerprints;` 原样丢弃）；:349 insert 即覆盖旧值。
- 问题：每 spawn 白付一次全表克隆，死变量掩盖意图（只需要 previous 值）；188 扇出下并发同名 spawn 后写者抹掉先写者基线——A insert(无告警)、B insert(与 A 比较告警一次)，第三个同名 spawn 只与 B 比较，A 维度漂移永久不可见。
- 失败场景：4 路并发两路同名 agent：漂移检测退化为「只对最后一个写入者生效」；快照死代码表明「会话记录集」不变量并未真正建立。
- 修复方向：删克隆（match 直接返回 previous）；如需保留每 spawn 基线则改 entry 不覆盖或多值记录。

---

### 六、归因残余与渲染残留（P2）

#### F14 [P2|PLAUSIBLE] reap 批次 turn_id 取 store 末事件——废除覆写后的残余位置推断，可能归因到 subagent_id —— 已修复 2026-09-09(J)

- 位置：crates/shadow-cli/src/interactive.rs:1955（`store.load()` 末事件 `turn_id` 作为 reap 批次 turn_id）；同型 crates/shadow-cli/src/rpc.rs:483。
- 问题：drain 覆写废除后，落盘流末事件可能是子事件（turn_id=subagent_id）；后台 hook 失败 reap 若在子事件收尾后触发，失败记录被归因到该子。
- 失败场景：回合以 drain 的子事件收尾后发生后台 hook 失败：reap 行 turn_id=某 subagent_id，按 turn_id 关联 hook 失败与回合的消费方全部错位。
- 修复方向：reap 批次显式携带当前父回合 id（上下文里有），不再从 store 末事件位置推断。
- 修复（2026-09-09 J，41e7444）：取证升级=缺陷类为「caller 侧父归因 envelope 的
  turn_id 靠位置推断」，全仓 7 站点同型（rpc 483 区/603 区、run 2627 区/2653 区/3390
  区、interactive 1966 区/2552 区）+ interactive Quit 臂 store.load 全文件读取块。
  根修：core `AgentLoop` 增 `last_turn_id()`（counter 本形）+ `parent_envelope(seq,
  kind)` 单源构造器（origin: None 构造保证），7 站点全部改走单源；store.load 读取块
  删除（append_batch 写边界自分配 seq，187-F2 结构已证）。core 双语义测试（真委派回合
  child 归因记录上两 turn-id 源分叉判别）+ cli 结构守卫（生产面位置推断模式灭绝 +
  各文件 helper 站点计数钉 2/2/2）。mutation M1（helper 改 next_turn_id）/M2（站点
  回退位置推断）均红→绿。

#### F15 [P2|CONFIRMED] resume 重放复活永久 ⏳ 行 + usage 先到默认 ok:true 无事实来源 —— 已修复 2026-09-08(D)

- 修复：`SubagentDone{ok,...}` 拆为 `usage: Option<SubagentUsageFold>`（usage 只写计量）+ `state: SubagentState{Running,Finished,Failed,Unknown}`（ok 面只由 stop 写入方设置：Finished/Failed）；usage 先到时行保持 Running 诚 face。`Model::archive_unstopped_subagent_rows()` 在 interactive 重放循环后调用：无 stop 的 Running 行折叠为 Unknown（face 显示 `· <label> · unknown outcome (stop record lost)`），永久 ⏳ 复活消除；有 stop 的行保持终态。测试钉 usage-非-ok / 归档-无-⏳ / 终态-保持三面。

- 位置：crates/shadow-tui/src/render/mod.rs:1856（apply_subagent_start 无对应 stop 时行永驻）+ :1913（`get_or_insert(SubagentDone{ok:true,..})` 臆断默认）。
- 问题：委派进行中崩溃 → resume：盘上有 Start（摘要落盘保证）无 Stop，重放后 task 卡内出现永远转圈的行，每次未来 resume 重复复活；usage 先于 stop 到达时 ok 被默认为 true（运行时真实顺序正是 usage 先 push），若 stop 缺失行永久显示 ok=true。
- 失败场景：崩溃后 resume 的会话里，历史 task 卡挂着一条「运行中」的子代理行，与实际状态矛盾且无清理机制。
- 修复方向：重放收尾时对无 stop 的行归档为未知终态（或 resume 面不重建旁表，只渲染盘面折叠态）；ok 只由 stop 写入方设置。

#### F16 [P2|CONFIRMED] audit depth 场景测试从未调用被测系统 project()，回读自己手造的字段 —— 已修复 2026-09-09(J)

- 位置：crates/shadow-audit/tests/audit.rs:800 区（`test_spawn_records_depth_in_audit`：手工构造带 origin 的事件后 filter_map 回读 origin.depth 断言 [1,2]；仅 `is_audit_event` 两个布尔为真实断言）。
- 问题：同义反复断言（040 纪律禁止的 `x == x` 字段版）：audit 投影若丢 origin/depth 该测试照样绿；spec「depth 进审计链」场景零真实覆盖。
- 失败场景：未来 audit 投影重构丢掉 origin 归因：测试全绿、审计链归因面静默失效。
- 修复方向：测试改为构造原始事件 → 调 `shadow_audit::project` → 断言投影输出携带 depth。
- 修复（2026-09-09 J，41e7444）：按 spec 187「depth 进审计链」场景（三层 spawn 链
  0→1→2）重写 test_spawn_records_depth_in_audit——构造三层原始事件 → 真 `project()`
  → 断言投影 summaries 携带 depth=1/2/3 递增链。mutation M3（project 臂删 depth）
  红→绿，旧同义反复形态对该 mutation 必绿=判别力实证。

---

### 七、协议与资产（P2/P3）

#### F17 [P2|CONFIRMED] v10 会话样本资产被原地改写 version 10→11，历史 wire 形态证物销毁 —— 已修复 2026-09-09(I)

- 修复：git 历史原字节恢复 v10（a0966bf）与 v11（08f43fd）快照另存
  `shadow-155-session-record-sample.v10.jsonl` / `.v11.jsonl` 冻结证物（不随
  wire 演进随动）；新 protocol 守卫 test_frozen_wire_sample_archives_are_pinned
  钉双档案 header version 恒 10/11 + kind 序列，原地改写即红（mutation M2 验证）；
  spec 155 已定决策补「活样本随动 + 历史快照冻结」双轨表述。取证补充：该资产族
  为手写目标形态样例（tool_call 行 `name` 键与时代 wire `tool_name` 不一致，
  自创建提交 6c865d1 即如此），故档案不做「当前 reader 可读」断言——legacy 行
  兼容语义由 serde legacy-shape 测试族独占承担。

- 位置：specs/assets/shadow-155-session-record-sample.jsonl:1。
- 问题：shadow-155 的兼容性证物（v10 时代真实文件形态）被销毁；155 spec 文本仍引用该资产。未来 v11→v12 沿用此先例继续原地改写，历史格式证据链丢失。
- 失败场景：需要验证「v10 文件被新二进制读取/续写」回归时仓库无样本；155 相关断言若按旧字节比对假失败。
- 修复方向：git 历史恢复 v10 版本另存（如 `*.v10.jsonl`），v11 样本独立成文件。

#### F18 [P3|CONFIRMED] lib.rs 文档「origin-bearing lines require a v11 writer」与降级通道实际行为自相矛盾 —— 已修复 2026-09-09(G2)

- 修复：v11/v12 doc 段重写为如实描述——origin 是 Event 字段不归 min_session_version omit 通道管，additive 于所有版本行、无 writer 版本约束（附录A#2 证据承接）；v12 段注明 usage 行 v11 存量兼容语义。

- 位置：crates/shadow-protocol/src/lib.rs:68（doc 声明）对照 crates/shadow-protocol/src/event.rs:2829 区（`test_v11_events_downgrade_to_v10_header` 自证 origin 绕过 omit 通道原样写进 v10 头文件）。
- 问题：writer 要求无任何机制承载：origin 是 Event 字段不归 `min_session_version` omit 通道管，v1 词汇 + origin 的行照写 v10 文件。对 shadow 自家 serde reader 无害（已核实 Event 无 `deny_unknown_fields`），但文档承诺与机制脱节。
- 失败场景：下游按 doc 实现「v10 文件不含 v11 内容」的假设会踩雷；文档与测试注释各说各话。
- 修复方向：doc 改为如实描述（origin 字段 additive 于所有版本行、无 writer 版本约束），或降级通道补 origin 剥离并落实 doc。

#### F19 [P2|CONFIRMED] 源码切片守卫窗口手工放大（3600→4600、4200→5200），守卫退化为前缀抽查 —— 已修复 2026-09-09(I)（取证升级：4600 窗口已实际截断臂尾）

- 修复：两守卫窗口改结构切片「臂起点到下一 select 臂（`event = rx.recv() =>` 锚）」
  （与 180 dream-route 守卫同型先例），魔数整体消失；Ok 臂守卫补尾锚两条（外层
  `live view lagged` + Closed 臂注释锚）——取证发现 4600 窗口**已经**截断 rel=4689
  处的 lag 锚，非未来风险而是现行缺陷；mutation M1（窗口退回 4600）→ 尾锚红 →
  恢复绿。

- 位置：crates/shadow-cli/src/interactive.rs:6413、:10173（本 commit 两处 `&source[arm..arm + N]` 魔数放大）。
- 问题：窗口与臂实际长度脱钩：臂尾段（第 4600/5200 字节之后）未来误删 `model.apply(event)` / `flusher.push` 时守卫静默通过；每次改动需人工再放大。
- 失败场景：live 臂尾段回归被守卫漏检，结构锚断言全绿而生产行为已坏。
- 修复方向：窗口改为「臂起点到下一 fn/臂边界」的结构切片（find 下一个锚点），或语义测试覆盖全臂。

---

### 八、复用/简化/效率（P3）

#### F20 [P3|CONFIRMED] 子事件 seq 分配 `events.len() as u64 + 1` 四处字面量，与 contract 038 单源 next_seq 重复 —— 已修复 2026-09-09(G1，取证升级为活缺陷)

- 修复：next_seq 升 pub(crate) + 新 next_seq_at(count) 单源；四处字面量替换；新 renumber_tail 在 attribute_tail 后 / live_send 前归一三处收割点的子局部 seq。取证升级：非纯整洁——Start seq=1 与子 turn-1 首事件 seq=1 在 produced vec 内真实碰撞，Phase E live_forwarded 去重键 (subagent_id, seq) 对 HashSet 静默吞记录；两新测试钉全委托 seq 严格递增唯一（含多回合情形）。mutation 自检 M1 置空 renumber_tail → 测试红 → 恢复绿。

- 位置：crates/shadow-core/src/subagent/mod.rs:386（同形态 :405/:424/:439）；agent/mod.rs:502 有既有单源 `next_seq(events)`。
- 问题：子事件 seq 语义双源并存；且子 payload 事件带子循环 turn 局部 seq（每回合从 1 起），与 Start/Usage/Stop 的 len+1 序列在 produced vec 内重复非单调——今日由两个 drain 站点再编号掩盖，188 live 转发或任何直接消费 drain_events 的面会暴露。
- 修复方向：subagent 侧复用 next_seq；produced vec 内 payload 事件的 seq 在源头归一。

#### F21 [P3|CONFIRMED] 指纹手写重走 registry 遍历，未调用其文档引用的单源 registry_tool_pairs —— 已修复 2026-09-09(F)

- 修复：手写遍历删除；指纹材料由 `compose_child_prefix` 经 `registry_tool_pairs(child_registry_at_depth(spec, depth))` 产出（单源收敛，过滤/顺序语义与 prompt listing 永不分叉），再进 compose_system_prompt 组装。

- 位置：crates/shadow-core/src/subagent/mod.rs:454（对照 crates/shadow-core/src/prompt/mod.rs:301 `registry_tool_pairs`——函数文档引用它却没调用它）。
- 失败场景：registry_tool_pairs 未来加过滤/顺序语义变化时指纹材料不跟，「cannot disagree」承诺被自己的引用关系打破。
- 修复方向：指纹材料由 registry_tool_pairs 生成（含 F11/F12 修复后的过滤规则）。

#### F22 [P3|CONFIRMED] "task" 工具名字面量三处硬编码无共享常量 —— 已修复 2026-09-08(B)

- 修复：`pub const TASK_TOOL_NAME: &str = "task"`（subagent/mod.rs 单源）；深度过滤、指纹过滤与 TaskTool 定义三处引用；task 工具错误面两处 `tool: "task"` 一并收敛。

- 位置：crates/shadow-core/src/tooling/mod.rs:2134（定义）、subagent/mod.rs:292（深度过滤）、:464（指纹过滤）。
- 失败场景：工具改名需人肉找全三处，漏改则深度过滤与指纹材料静默失配。
- 修复方向：`pub const TASK_TOOL_NAME` 单源三处引用。

#### F23 [P3|CONFIRMED] SubagentUsage 的 subagent_id/agent_name 与 envelope origin 完全重复编码 —— 已修复 2026-09-09(G2，用户定夺根修 A)

- 修复：kind 删除归因字段（只留计量字段），归因统一走 envelope origin 单源（audit 改读 origin 与 TUI 对齐，构造点唯一化顺手删 finish_gated 死参）；wire 11→12（min_session_version(usage)=12：v11 头降级 omit usage 行=既有纪律的有界损失；v11 存量行新 reader 可读零可见性损失）；shadow-contract changelog+migration registry 登记 v12；spec 187 已定决策+场景同步修订；187-F18 doc 如实化随同闭环。mutation 自检 M3 回拨版本 → 降级测试红 → 恢复绿。

- 位置：crates/shadow-protocol/src/event.rs:340（kind 内两字段）对照 :43-51（origin 恒带同值）。
- 失败场景：同一信息两处承载，手工构造事件时两份可不一致且无守卫；消费方各取一份（TUI 用 origin 版、audit 用 kind 版）。
- 修复方向：kind 只留计量字段（token/rounds/duration），归因统一走 origin。

#### F24 [P3|CONFIRMED] drain 守卫测试内死表达式：`.filter(|_| false)` 恒零计数 + 结果未断言 —— 已修复 2026-09-09(H)

- 位置：crates/shadow-core/src/subagent/tests.rs:1777（`test_drain_no_longer_overwrites_turn_id`）。
- 失败场景：守卫实质强度只剩单条子串检查；半成品死代码误导读者。
- 修复方向：删死表达式或接通断言。
- 修复：死表达式删除，守卫接通三重真断言：①生产面 `event.turn_id = ` 直接覆写零处；②`clone_from(&turn_id)` 恰 1 处（父侧 steer/hook envelope drain 的合法写点，第二处即回归）；③两个 `runner.drain_events()` 站点 ±200 字节窗口内零 turn_id 写。行为面（子事件 turn_id 存真）由 agent/mod.rs 既有 test_task_tool_lifecycle_events_reach_parent_stream 真测试覆盖。

#### F25 [P3|CONFIRMED] 每子事件 origin 双重克隆 + 指纹每 spawn 全表重算 —— 已修复 2026-09-09(F，OnceLock 半项证伪)

- 修复：origin 单克隆 `event.origin = Some(origin.clone())`（每归因事件一次堆分配，原临时形态双分配）。
- OnceLock 指纹缓存半项**证伪**（性能/稳定性定夺）：其前提「registry 会话内不变」与 contract 186 文档矛盾（interactive 中途注册 MCP 工具进同一 registry Arc）；缓存需 (name,depth) 双键且冻结后守卫对真实漂移源失明——正是指纹机制的存在理由。每 spawn 重算成本=一次子注册表构建+组装+FNV（微秒级，相对子代理秒级 provider 往返可忽略）。稳定性完胜，不缓存。

- 位置：crates/shadow-core/src/subagent/mod.rs:568/:609（`event.origin.clone_from(&Some(origin.clone()))` 每事件两次堆分配）+ :462（registry 与 max_depth 会话内不变，材料恒定却每 spawn 重建拼接+哈希；186 MCP 接入后工具表可观，188 扇出 4 路并发各算一遍）。
- 修复方向：`event.origin = Some(origin.clone())`（等价少一次临时）；指纹构造时 OnceLock 缓存。

#### F26 [P3|CONFIRMED] subagent-row 渲染循环折叠/展开两分支逐字复制 —— 已修复 2026-09-08(D)

- 修复：抽 `push_subagent_row_texts(rows, card)` 单源两处调用；行 face/glyph 各自单源（`subagent_row_face`：Running=label、Finished/Failed=Done 计量面、Unknown=未知终态面；`subagent_row_glyph`：⏳/✓/✗/·）。

- 位置：crates/shadow-tui/src/render/mod.rs:1283 与 :1326（同一段 `format!("  ⎿ {face} {label}")` 循环两份拷贝）。
- 修复方向：抽 `fn push_subagent_rows(rows, subagent_rows)` 单源两处调用。

---

### 附录 A：已证伪候选（评审留痕）

1. consolidate_deltas 归并跨父子边界——drain 站点物理上恒被父事件隔开：task ToolCall（父）先于 drain、ToolResult（父）后于 drain，父子 delta 相邻不可达，归并谓词缺陷今天无法触发。留观察：188 live 转发落地后该前提失效，届时需复查（delta index 归一 + origin 参与切分）。—— 已复查并修复 2026-09-09(E)：live 转发落地使父子 delta 相邻可达，`consolidate_deltas` 切分谓词对 Text/Reasoning 双 run 加 `head.turn_id == event.turn_id` 一致性（跨 spawn 边界必切，同 spawn 原语义不变），protocol 单测钉「父 0/1 + 子 2/3 + 父 2」三段不归并。
2. origin 字段对旧 serde reader 的兼容性——已核实 Event 无 `deny_unknown_fields`（event.rs:21-22），旧二进制 serde 忽略未知键，实际无害（doc 层面矛盾归本节 F18）。
3. TUI ⏳ 字形违反「禁 emoji」——`\u{23f3}` 转义字形面向终端用户渲染，与既有 ●/⎿/✓ 先例同型，判定不属规则针对的代码/注释字面 emoji；其循环重复归本节 F26。

### 附录 B：修复轨道建议（待用户定夺）

- F1+F2+F3 同族（摘要落盘双向失效）：一个修复单元，谓词升 protocol 单点 + 四入口统一。
- F4 独立 P0（深度死接线）：与 188 清单 F5 同一缺陷，两份评审合并处置。
- F10 与 188 清单 F1–F4 同根（取消/失败路径丢记录）：合并设计一次闭环。
- F5+F6+F15+F26 同族（TUI 行机制重做）：行挂卡片自身，顺带修测量/绘制分叉与 resume 残留。
- F7+F8+F9+F11+F12+F13 同族（指纹/live 面按 spec 补齐或修订 spec）：需先定夺方向再动合约。（F7/F8 已由 Phase E 按 spec 补实现，2026-09-09；F9 前两测试已由 C 类机制化；F11/F12/F13 归 Phase F。）

---

## 存档：subagent 可观测性调研（187/188 设计期，2026-09-07）

> 以下为合约 187（08f43fd）/ 188（86c4f3f）设计期的调研存档，证据取自 HEAD 47820be；
> D 节纠错项（drain 覆写、深度守卫缺失）已由 08f43fd 闭环，B 节「v1 单并发」已被 86c4f3f 推翻。

### shadow 侧（Phase 1，证据均 HEAD 47820be）

#### A. TUI 运行期显示（问 1）
- `SubagentStart` → 时间线插入 notice 行 `Subagent started: {agent_name} ({subagent_id})`；`SubagentStop` → `Subagent finished: {subagent_id} ok={ok}`（crates/shadow-tui/src/render/mod.rs:1688-1697, 1786-1790）
- `task` 工具块：标题 "Task" + description 参数摘要（render/mod.rs:1084, 1109），与普通工具块同型
- **无**：运行中 subagent 列表/计数、运行时长（elapsed）、subagent 当前动作 spinner、后台化/展开面
- 时点缺陷：事件 drain 发生在 `task` 工具**完成后**（crates/shadow-core/src/agent/mod.rs:3024-3034，`TaskRunner::drain_events` 批量取出）。即 subagent 运行期间父循环阻塞在工具 await 上，start notice 与子文本都是**结束后**才一次性渲染——运行中用户只看到 task 工具块 pending
- TUI `apply()` 完全不读 `turn_id`（grep 全文件仅测试 fixture 出现），子回合 TextDelta/ToolCall 与父回合文本在时间线上**无视觉区分**

#### B. Session 日志（问 2）
- wire 事件：`SubagentStart{agent_name, subagent_id}` / `SubagentStop{subagent_id, ok}`（crates/shadow-protocol/src/event.rs:168-174）；审计投影含 subagent 生命周期（event.rs:499-513，contract 049 单源）
- 子 agent 全部事件（TextDelta/ToolCall/ToolResult/Error）以 `turn_id = subagent_id`（uuid v7）extend 进父事件流落盘（crates/shadow-core/src/subagent/mod.rs:276-310, 381-445）
- 可追溯性结论：**具备**。凭父 session JSONL 单文件可重建：哪个 agent（agent_name）→ 何时开始（start ts）→ 做了哪些调用（同 turn_id 的 ToolCall/ToolResult）→ 何时结束（stop ts）→ 成败（ok）；时长 = start/stop ts 差
- 无独立 sidechain 文件：子对话内联父 JSONL；无进度/心跳事件（运行中无增量可见性）；token 用量无 per-subagent 记录（TurnUsage 归属不分 turn_id）
- v1 单并发：one child at a time, no parallel fan-out（crates/shadow-core/src/subagent/mod.rs:8）；hook `agent` 同步 spawn 走 block_in_place 嵌套 runtime（crates/shadow-cli/src/run.rs:1540-1567）

#### C. 三家对比（Phase 2）

##### pi（earendil-works/pi，TS/Bun）
- **内核无原生 subagent**：usage.md:304 明文排除；官方 examples 扩展 `subagent/index.ts`（1033 行）= 子进程方案
- 子 agent = 独立 pi 进程 `--mode json -p --no-session`（index.ts:300）：**无子会话文件**，全部痕迹嵌父 JSONL 单条 toolResult.details
- 并发 cap：MAX_PARALLEL_TASKS=8 / MAX_CONCURRENCY=4（index.ts:33-34）；聚合状态行 `N/M done, K running`（index.ts:633）
- TUI：单任务 60 字符预览 + parallel 每任务一行 `─── agent名 ⏳/✓/✗`（index.ts:945-952）；**无耗时显示**（grep elapsed/duration 零命中）；usage 行只有 turns/tokens/cost/ctx/model（index.ts:57-68）
- 运行中间态经 onUpdate 进 TUI 但**不落盘**；落盘只有最终 toolResult（agent-session.ts:640-657）
- 可追溯性：details 内嵌完整子消息序列可重建内容，但**无起止事件词汇**，耗时只能靠 entry timestamp 差分；details 一旦被裁剪子痕迹全失
- harness lanes（subagents 正式设计）文档先行，`createLane` 抛 HarnessNotImplemented（agent-harness.ts:447-449）

##### codex（Rust，HEAD 902bd9e）
- **原生 subagent 两代**：multi_agent_v1（默认开，spawn/send_input/wait/close/resume 五工具）+ v2（默认关，路径寻址+加密邮件+list/followup）；深度限制报错 "Agent depth limit reached. Solve the task yourself."
- **一 thread 一 rollout 文件** `rollout-<ts>-<thread_id>.jsonl`；父子三层冗余关联：①子 SessionMeta.parent_thread_id/source=SubAgent{parent,depth,agent_path,nickname,role} ②父事件 receiver_thread_ids ③SQLite thread_spawn_edges 表
- 事件词汇：collab_agent_spawn_begin/end 等 10 个 EventMsg——**全部 transient 不落盘**（rollout/policy.rs:126-131）；落盘面=ItemStarted/ItemCompleted 携带 TurnItem::CollabAgentToolCall（status/agents_states/started_at_ms/completed_at_ms）
- TUI 三面：①历史行 `• Spawned Robie [explorer] (gpt-5 high)` + `└` 详情 ②`/agent` 面板列 running + 最近 3 行活动预览 ③Alt+←/→ 切换 agent 视图，footer 显示当前 agent
- **TUI 无耗时上屏**（elapsed/duration grep 零命中；时间戳只在事件字段里）
- 事后重建：专职 `rollout-trace` crate 重放 rollout → InteractionEdge{source,target,started_at_ms,ended_at_ms}，live 写入与离线重放同 schema
- 缺口：spawn 边最终对账依赖 SQLite（纯 JSONL 只有单向 parent 声明）；begin/end 事件流在文件里不存在

##### claude code（ccb 单源 monorepo，重组 TS）
- **默认后台优先**：run_in_background 默认 true（AgentTool.tsx:182-187）；2 秒即示 `(ctrl+b to run in background)`；launch 即回 `Backgrounded agent (↓ to manage · ctrl+o to expand)`
- TUI 并发呈现：分组行 `Running N agents…`（UI.tsx:948-966）+ 每 agent 一行树形 `└─ {type} ({desc}) · N tool uses · X tokens`（AgentProgressLine.tsx:72-94）+ 最近活动描述（collapseReadSearch 折叠 `Searching for 3 patterns, reading 2 files…`）；最多 3 条进度消息（MAX_PROGRESS_MESSAGES_TO_SHOW=3）
- elapsed：进度行无秒表；完成后 `Done (N tool uses · X tokens · {duration})`（UI.tsx:408-414）；详情面板才有实时秒表（AsyncAgentDetailDialog）
- 生命周期通知：完成注入 `<task-notification>` 含 usage{total_tokens,tool_uses,duration_ms} 进父回合（localAgentTask.tsx:316-344）
- 日志：**子代理独立 sidechain 文件** `<sessionId>/subagents/agent-<id>.jsonl` + meta.json sidecar（sessionPaths.ts:79-90）；每条带 isSidechain/agentId/parentUuid 三字段（logsTypes.ts:237-247）
- **进度不落盘**：progress 类型定性 ephemeral 禁入 JSONL（sessionStoragePredicates.ts:16-28，历史上曾致链分叉事故）；落盘只保留可重放对话本体 + 周期性 task-summary（每 min(5步,2min)）
- 可追溯：glob agent-*.jsonl 即枚举全部子代理，链可完整重建

#### D. 纠错（对 Phase 1 B 节的修正）

- **子事件归因是位置推断而非字段归因**：drain 时 `event.turn_id = turn_id.to_string()` 把子事件 turn_id **覆写为父回合 id**（crates/shadow-core/src/agent/mod.rs:3024-3034）；subagent run() 内先写的 turn_id=subagent_id（subagent/mod.rs:281）被覆盖。子 ToolCall/TextDelta 在 JSONL 里只靠「夹在 SubagentStart/Stop 之间」的位置归属，无字段级 subagent_id。
- 推论：v1 串行下可追溯成立，但**并行扇出下位置归因立即失效**（事件交错）；这是扇出前置阻塞项。
- **递归深度无守卫**：默认 spec 不限制 allowed_tools → 子注册表含 `task` 工具本身（subagent/mod.rs:250-256），子可再 spawn 孙代；max_turns 默认 1 只限单回合数不限 spawn 链深。codex 有深度报错，shadow 无——稳定性缺口。
- 子 TextDelta 经预算帽后进入父事件流，TUI apply() 不分 turn_id → 子文本与父文本在时间线上混排无视觉归属（render/mod.rs:1558-1585）。
