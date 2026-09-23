# 审核报告：shadow-core / subagent 子模块（`crates/shadow-core/src/subagent/`）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-23 |
| 审核方式 | 静态审查（逐行读完 `subagent/mod.rs` 全部生产代码 + `subagent/tests.rs` 全量测试）+ 跨 crate 装配/消费点核对 + 复核运行（模块测试套件、clippy）。**本次未向仓库写入任何代码或测试**（按本次审核约束），故所有结论均以代码推导 + 既有测试运行结果为依据 |
| 审核范围 | `crates/shadow-core/src/subagent/`（mod.rs 1960 行生产代码、tests.rs 5426 行）；消费/装配面只核对其与本模块的契约边界：`tools/mod.rs`（`SubagentRunner` trait）、`tooling/mod.rs`（`TaskTool`）、`agent/turn.rs`（live 转发 + drain + 去重账本）、`agent/events.rs`（`forward_live_event` / `already_live_forwarded`）、`rollout`（子日志分流）、`protocol`（事件词汇/落盘判定）、CLI 四入口装配（run/rpc/interactive/serve）+ SDK harness |
| 参照合约 | 026/097/101/105/113/**124 R7**/129/148/153/155/156/169/**187**/**188**/193/204/208/209/211/213/215/216；设计面 `doc/subagent-mechanism-design.md` |
| 工作区状态 | 树上存在与本模块**无关**的未提交改动（`tooling/mod.rs` 子进程输出常量单源、`hooks`、`lua`、`protocol`、`sandbox`）；`subagent/` 两文件与 HEAD 一致，本报告不涉及那些改动 |
| 未做 | 未跑 `agent-spec lifecycle`（仅读 spec 文本做逐条比对）；未审其它 crate 本体；未做真机 tmux 复现 |

**严重度定义**（沿用 `doc/review/` 家族）：P1 = 合约违反 / 数据错误且生产装配路径可达；P2 = 明确缺陷（行为错误、成本损失、或**测试无法证伪**的 critical 场景）；P3 = 合约-实现漂移 / 覆盖缺口；P4 = 卫生与待定夺。

## 结论

**生产主干质量高**：单源纪律（`compose_child_prefix` 前缀与指纹同字节、`child_may_spawn` 一条准入规则同时驱动注册表过滤 / 指纹材料 / runner 装配、`TaskRunner::at_depth` 单装配漏斗）、失败也带走完整记录集（`FailedWithRecords`）、排队超时合成 `stop(ok:false)`、`MIN_QUEUE_BUDGET` 修掉「紧超时→无超时」的反转、记录面全保真 / 注入面双预算（报告 8000 / 载荷 1000，CJK 按 token 计）、截断标记至多一枚、真实嵌套（`self_handle` Weak + `child_runner_for`）都已落地且注释写清了「为什么」。`cargo test -p shadow-core subagent` = **107 passed / 0 failed**，`cargo clippy -p shadow-core --all-targets` **零警告**；生产段零 `unwrap()/todo!()/unimplemented!()`、零 file 级 allow、零 `unsafe`（3 处 `expect("...lock")` + 1 处可证 `unreachable!` + 2 处带 reason 的 `#[expect]`）。

问题集中在两个断面：

1. **装配面与传输面的两处 P1 仍然存在**（S-1 / S-2）。二者已由 2026-09-22 的 `doc/review/shadow-core-agent.md`（AG-1 / AG-2）报出；本报告**独立复核后确认其在 HEAD 仍成立**，并把机制推导写细（尤其 S-2 的三面投递账本，用一个可证的序列推出重复投递，不依赖实证）。
2. **测试面从未被单独审核**，本次逐条核对后发现问题：**两条 `critical` 场景 + 一条 188 场景绑定的测试无法证伪被测属性**（S-3/S-4/S-5），**两个「panic 隔离」场景与一个「中断收割」场景的测试根本不制造前提**（S-6/S-7）。`tests.rs` 5426 行里这五处是「名字/注释承诺 A，断言只验证了 B」的形态，与 111（评审-测试有效性）的立场直接冲突。

另有一处**合约漂移**（S-8：188 的排队预算决策被 208 反修订但 188 本体无修订注，同一测试名同时绑两个反语义场景）与一处**提示面缺口**（S-9：子代理前缀缺 `available_agents` 列表，而它的 `task` 工具描述正指向该列表）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| S-1 | **P1**（前序 AG-1，复核仍成立） | 生产装配把子代理 base context 裁成 6 字段，`child_context_for` 克隆的 ssh / ssh_session / web_search / bash 前缀 / file_history / lsp_edit / approval 在**全部生产入口**恒为 `None`——违反 124 R7 / 156 / 193 / 169 / 129，而单测用「直连 `SubagentRuntime::new` + 全字段父上下文」构造全绿 | `subagent/mod.rs:1913-1917`（vs `child_context_for` `:460-530`） |
| S-2 | **P1**（前序 AG-2，复核仍成立） | 记录转发三面投递（relay / harvest re-offer / drain）配「命中即删」账本 → relay 已投递的记录被 drain **再发一次**（JSONL/TUI 双行）；且 relay 无条件覆写 `origin`，把孙代理记录（含 usage/stop）贴成子代理身份，与同文件 `attribute_tail` 的反规则直接矛盾 | `subagent/mod.rs:1096-1126`、`:1318-1335`；`agent/events.rs:166-197`；`agent/turn.rs:1518-1525` |
| S-3 | P2 | 187 **critical** 场景「交错流中按 origin 重建单子代理时间线」绑定的测试不产生交错、不落盘、不重建时间线，断言只复述运行时自身不变量 | `subagent/tests.rs:2795-2832`（spec 187 场景族 origin-attribution 首条） |
| S-4 | P2 | 188 **critical** 场景「完成先后不扰动回填序」绑定的测试断言**恒真**（`slow_found \|\| slow_id.is_some()`），完全没有断言回填序 | `subagent/tests.rs:4149-4246`（`:4243` 为断言） |
| S-5 | P2 | 188 场景「task 不再阻塞同批后续调用」绑定的测试断言无法区分并行与串行（barrier 语义下同样通过） | `subagent/tests.rs:5278-5360`（`:5354` 为断言） |
| S-6 | P3 | 187「子崩溃不阻断父回合」+ 188「单子 panic 不炸批」两场景绑定的测试**都不制造 panic**（跑 `EchoProvider` 正常路径） | `subagent/tests.rs:3241-3252`、`:4839-4865` |
| S-7 | P3 | 188 场景「中断收割交错流归因完整」绑定的测试**从不触发中断**（未装 cancel flag、未翻转） | `subagent/tests.rs:5078-5157` |
| S-8 | P3 | 188 决策「排队时间计入该委托的 turn_timeout 预算」已被 208 反向修订（排队限时独立），但 188 本体无修订注；测试名 `test_queue_time_counts_toward_timeout` 现绑 208 的**反语义**场景 | `specs/shadow-188-*.spec.md:22`、`:64-70`；`specs/shadow-208-*.spec.md:26`、`:170` |
| S-9 | P3 | 子代理组合前缀把 `agents` 层传空 → 子代理提示词里**没有** `available_agents` 段，而它的 `task` 工具描述写着 "(see the available_agents listing)"、schema 也指同一列表 | `subagent/mod.rs:943`；`tooling/mod.rs:2467-2468` |
| S-10 | P4 | （跨引用，非本报告新发现）子注册表用 `register` 复制工具，丢扩展层来源：子注册表里 `is_builtin` 对扩展工具返回真，206 的 todo 提醒边界可能误触发 | `subagent/mod.rs:562-577`；消费点 `agent/turn.rs:357`；前序 `doc/review/shadow-core-tools.md` TS-10 |
| S-11 | P4 | （跨引用，非本报告新发现）`compose_child_prefix` 组合失败时 `unwrap_or(identity)` 静默降级，且空前缀**根本不设置系统提示词**（零事件零警告） | `subagent/mod.rs:953`、`:1023`；前序 `doc/review/shadow-core-prompt.md` PR-6 |

## 详细发现

### S-1（P1）子代理 base context 被裁成 6 字段：124 R7 / 129 / 156 / 169 / 193 / 204 的可继承能力在生产全部缺失

生产装配（run / rpc / interactive / serve / SDK **共用**，`shadow-cli/tests/invariant_guards.rs:882-935` 把「三入口只走这一个点」钉死）：

```rust
// subagent/mod.rs:1913
let mut base = ToolContext::new(context.cwd.clone(), context.spill_dir.clone());
base.permission.clone_from(&context.permission);
base.sandbox.clone_from(&context.sandbox);
base.accepts_images = context.accepts_images;
base.timeout = context.timeout;
let runner = Arc::new(cli_runtime_tuned(..., Arc::new(base), ...));   // :1918-1925
```

而运行时构造子上下文时是从 **base** 逐字段克隆（`child_context_for`，`:460-530`）：`ssh` / `ssh_session` / `bash_command_prefix` / `web_search` / `file_history` / `lsp_edit` / `approval` —— 这 7 个字段在 base 里恒为 `None`，克隆等于没克隆。（`question` / `lsp_diagnostics` / `skill_gate` 不在克隆列表里，是**有意**不继承，与本条无关。）

调用方确实把它们装配好了：`shadow-cli/src/run.rs:1487 gated_context`（调用点 `:3213`）做 `with_ssh` / `with_bash_command_prefix` / `with_web_search` / `with_file_history` / `with_exec_timeout`，`run.rs:1239 attach_lsp_faces`（调用点 `:3252`）挂 `lsp_edit`，interactive 面 `interactive.rs:509 with_approval`；随后**原样**传入 `wire_runtime_capabilities_tuned`（`run.rs:3291`、`interactive.rs:547`、`rpc.rs:321`、SDK `harness.rs:113`）。

具体失效形态（失败面可指认）：

- **124 R7**：`builtin_registry` 无条件注册 `ssh`，子注册表按 allow/deny 透传 ⇒ 子代理工具表里有 `ssh`，但子上下文 `ssh == None` ⇒ 调用恒返回 `SshConfigError::Unconfigured`（"no [ssh] section"，**误导性归因**）。
- **156**：父配了搜索密钥时 `web_search` 在子注册表里，`ctx.web_search == None` ⇒ 恒报 `"no web search provider configured"`（`tooling/mod.rs:3185-3191`）。
- **129**：子代理 `bash` 丢 operator 前缀 ⇒ 子代理的 shell 环境与父会话不一致（前缀是「每个 bash 命令前必跑」的操作者代码）。
- **193**：`file_history == None` ⇒ 子代理 `edit/write/apply_patch` 不进检查点，`/rewind` 覆盖不到子代理写过的文件（193 的覆盖主张落空）。
- **204**：`lsp_edit == None` ⇒ 子代理编辑不同步路由的 server，主循环随后可能基于陈旧 server 状态出诊断。
- **169**：`approval == None` ⇒ 交互式下子代理的 ask 判定走无 gate 分支**直接拒绝**，共享 `DialogApprovalGate` 的弹窗永不出现。

**为什么单测全绿**：`tests.rs:152`（ssh）、`:194`（bash 前缀）、`:219`、`:1481`（编辑跟踪）等都自己 `SubagentRuntime::new(provider, registry, Arc::new(parent_full_context))` 直连构造，父上下文是全字段的；唯一走生产装配的测试 `:1844 test_wire_runtime_shares_resolved_window` 只断言 compactor 窗口。`invariant_guards.rs` 对装配只做两串字符串检查。历史佐证：`base` 的这 5 行来自 2026-08-19 的 `8432f7d`，而 `child_context.ssh.clone_from(...)` 来自 `e66eb0f`（124 R7 当日）——那次只修了「拷贝方」，没修「来源方」，此后 129/156/169/193/204 各加一行拷贝，来源方一直没人回头补。

**建议**：(a) `base` 改为父上下文显式副本（`(**context).clone()`），需要「不继承」的字段由 `child_context_for` 的**克隆白名单**继续结构性缺席（现状已是）；或 (b) 若坚持白名单，把 7 个字段补进 base 并加一条**走生产装配**的守卫测试（用 `wire_runtime_capabilities_tuned` 造 runtime，再断言 `child_context_for(spec, 1)` 携带 ssh/ssh_session/web_search/file_history/lsp_edit/approval）。白名单形态的根本风险是「新增可继承字段时没人回来加一行」——(a) 把默认值改成「继承」，与 124 R7/156/193 的表述方向一致。

### S-2（P1）三面投递 + 「命中即删」账本 ⇒ 重复投递；relay 覆写 origin ⇒ 孙代理记录被贴成子代理身份

**(a) 重复投递（可证序列，不依赖实证）**。一条子代理记录 R 在父回合里最多经三面送达：

1. **relay**（`subagent/mod.rs:1096-1126`）：每回合一个 100ms ticker 尾随子的 `events_mirror`，把新记录 `try_send` 进 live 通道。父 `forward_live_event`（`agent/events.rs:166-186`）→ key 不在集合 ⇒ **insert(key) + emit**。
2. **harvest re-offer**（`subagent/mod.rs:1192`、`:1207`、`:1247`、`:1273` 四处 `Self::live_send(event.clone())`）：`run_child` 回合末把整批 turn_events 再推一次通道。父 `forward_live_event` → key **在**集合 ⇒ `remove(key)` 返回 true ⇒ **return（不 emit）**，**key 从此消失**。
3. **drain**（`agent/turn.rs:1518-1525`）：`runner.drain_events()` 把同一批记录交给 `already_live_forwarded`（`events.rs:189-197`）→ `remove(key)` 现在返回 **false** ⇒ **不跳过 ⇒ 再 emit 一次**。

结果：凡 relay 抓到过的记录，父事件流（→ 会话 JSONL / TUI 时间线 / 211 分流）里出现**两行**。注释所写的「每个 key 恰好被消费一次 —— 一条已转发记录不会被第二个面再投递」只对「两面」成立，而实际是**三面**。父回合的 `run_turn` 向量被 CLI 直接持久化，所以重复行会落盘。前序报告用探针实测过同一形态（`TurnStarted` 出现 2 次、drain 重发 12 条），本报告用上面的序列把机制钉死。relay 是否覆盖某条记录决定它是否重复 ⇒ 委托越长、relay 命中越多，重复比例越高（短委托可能只有 harvest 面 ⇒ 恰好不重复，这也解释了为何既有测试没红）。

**(b) origin 覆写（嵌套面）**。relay 的循环体：

```rust
let mut event = record.clone();
event.turn_id.clone_from(&subagent_id);   // :1117
event.origin = Some(origin.clone());      // :1118 —— 无条件
```

而同文件 `attribute_tail`（`:1318-1335`）写着**反规则**：「events that ALREADY carry an origin —— 孙代理 spawn 的记录 —— keep their own identity. Stamping the child's origin over them would collapse the spawn tree back into the positional inference the contract-187 drain rewrite just removed.」孙代理（depth 2，默认 `max_depth=2` 允许）的记录确实会进入子的 mirror（子的 `task` 工具 drain 后面把孙记录经 `emit_event` 记进 mirror，`agent/turn.rs:1518-1525` + `events.rs:130-136`），于是 relay 把孙代理的 `SubagentStart/Stop/Usage/TurnUsage/TextDelta` **全部**贴成深度 1 的子代理身份。因为去重键是 `(subagent_id, ts)`，覆写后的副本与孙代理自身的（直接 `live_send` 的）副本**键不同** ⇒ 两条都发出去：父流里出现「假的子代理生命周期」（多一条 rounds 更小的 `SubagentUsage` 与一条与其无关的 `stop`），且 `SubagentUsage` 按 187-F23 刻意不含 kind 内归因（origin 是唯一归因面），JSONL / `/status` / 211 子日志上无法与真记录区分。

**(c) 两条注释与实现漂移**（同族）：`renumber_tail`（`:1337-1341`）与 `next_seq`（`agent/mod.rs:588-597`）的说明仍写「the parent loop's live dedup key rides the **(subagent id, seq)** pair」——213 修订已把键换成 ts，注释没跟上（`events.rs:156-165` 的注释是现行正确版）。这正说明该键被换过一次、语义没有被重新论证。

**建议**：relay 改为「仅当 `event.origin.is_none()` 才贴身份」（或干脆不贴）；账本改「插入即判」语义（`if !set.insert(key) { return; }`）并按 spawn 生命周期清理，使 harvest re-offer 被正确吞掉而 drain 仍能识别「已投递」；补一条**嵌套 + live 通道同时激活**的端到端守卫（现有 `test_subagent_events_forwarded_live` 只在 runtime 层读通道、`test_grandchild_records_survive_parent_drain_without_rewind` 只走 drain 面，两个面从未同时激活——这正是缺陷存活的原因）。

### S-3（P2）187 critical「交错流重建时间线」的测试不产生交错、也不落盘

场景（spec 187）：假设「两个子代理并发运行且**事件交错进入父流**」／当「按 `origin.subagent_id` 过滤**落盘 JSONL**」／那么「每个子代理可独立重建 start ts / 落盘事件序列 / stop ts / **时长**，且互不串线」。

测试 `test_origin_attribution_parallel_interleave`（`tests.rs:2795-2832`）实际做的是：并发 `tokio::join!` 两个 spawn（这一步是真的），然后 `alpha.0.into_iter().chain(beta.0)` 把两组事件**首尾相接**（注释自己承认「以 beta 的事件集补充进同一条流再过滤」），既没有真实交错，也没有父循环、没有落盘、没有 ts/时长重建；断言只有两条：`assert_ne!(alpha_id, beta_id)`（uuid 必然成立）与「`turn_id == alpha_id` 的事件其 `origin.subagent_id == alpha_id`」——由于两者由 `run_gated` 从同一个 `origin` 变量写出（`:743-760`、`:1148`），该断言不可能失败。

即：**critical 场景的承诺（交错 + 落盘 + 按 origin 重建）没有任何测试在验证**。建议改为：真父循环两路 `task` 扇出 → 收集父 `events` → 按 `origin.subagent_id` 分组 → 断言每组含自己的 start/stop、`SubagentUsage.duration_ms` 与 start/stop 的 ts 差一致、且无他人记录混入（并顺带断言每组 `(origin, ts)` 唯一——那会同时抓住 S-2）。

### S-4（P2）188 critical「完成先后不扰动回填序」的测试断言恒真

场景（spec 188，标签 critical）：慢 A 先声明、快 B 先完成 → 结果 A 在 B 之前且 `call_id` 对应正确。

测试 `test_backfill_follows_original_order`（`tests.rs:4149-4246`）最后一条断言：

```rust
assert!(slow_found || slow_id.is_some(), "the slow child's own stream is intact");   // :4243
```

`slow_id` 由 `events.iter().find(...SubagentStart...).and_then(|e| e.origin.as_ref()).map(...)` 得到——只要有**任意**一个 spawn，它就是 `Some`；`slow_found` 是「某条 origin 流的文本拼起来等于 SLOW-RESULT」。因此该断言等价于 `assert!(true)`：它既没有比较 A/B 的**回填顺序**（两个 future 是 `join!` 之后按声明序各自取自己的结果，天然不会错序），也没有覆盖 orchestrator 的 `original_order` 机制。188 的 critical 场景实际由 `test_parent_cache_stable_under_fanout`（真实装配 + 请求字节）间接部分覆盖，但「回填序」本身无有效断言。建议：真实父循环一次批内两个 `task`（慢先声明），断言 `messages` 里两条 tool_result 的顺序等于 call_id 声明序，且慢任务确实后完成（用 provider 侧计数/时序证）。

### S-5（P2）188「task 不再阻塞同批后续调用」的断言不能区分串行与并行

场景：批内 `task` 后跟一个并发安全工具调用 → 后者与 task **同段并行启动**。测试 `test_task_no_longer_barriers_batch`（`tests.rs:5278-5360`）用一个 `ParkedRunner`（park 在 `Notify` 上）+ 一个读不存在文件的 `read`，睡 80ms 后 release，然后断言：

```rust
assert_eq!(outcomes.len(), 2, "both calls backfill");
assert!(outcomes[1].call_id == "call-read", "the read's outcome landed in its original_order slot");  // :5354
```

`outcomes` 本就按 `original_order` 回填，`outcomes[1]` 必然是 read ⇒ 该断言恒真；若 `task` 仍是 barrier（串行两段），同样的断言照样通过。真正的「同段并行」没有被观测。同类属性在 `test_orchestrator_parallel_limit_unchanged`（`:5159-5276`）里通过 in-flight 计数器观测到了，但那里两个都是 `task`（证明 task 之间并行，不是「task 与后置 read 同段」）。建议：给 read 换成一个可 park 的并发安全工具（或用 `ParkedRunner` + 一个 `probe` 静态工具），断言「read 在 task 仍 park 时已完成/已开始」（例如 read 完成后才 release task），否则断言无法证伪。

### S-6（P3）两个「panic 隔离」场景的测试都不制造 panic

- 187 场景「子崩溃不阻断父回合」→ `test_subagent_panic_isolated`（`tests.rs:3241-3252`）：跑 `EchoProvider` 的正常 spawn，只断言存在 start/stop——**没有任何 panic**。
- 188 场景「单子 panic 不炸批」→ `test_sibling_panic_isolated`（`tests.rs:4839-4865`）：三个 spawn 跑 `EchoProvider`，逐个断言 `stop(ok:true)`——同样**没有 panic**。

（真正的 panic 回填属性由 `tools/orchestrator.rs:1086 test_serialized_tool_panic_backfills_error` 对**普通工具**验证过，子代理面无对应测试。）建议：注册一个 `run` 里 `panic!()` 的工具，经子代理 registry 调用；断言父回合继续、该子结果为 Failed 文本、兄弟不受影响、runtime 记录仍 start…stop。

### S-7（P3）「中断收割交错流归因完整」的测试从不中断

188 场景：假设「4 路扇出**运行中被中断**」／当「兜底收割已产出事件」／那么「每路已产出事件 origin 归因完整且互不串线」。测试 `test_interrupt_harvest_attribution_complete`（`tests.rs:5078-5157`）用 `QuickProvider`（立即返回、无 park）跑完 4 个 spawn，**没有装 cancel flag、没有翻转**；注释自己写明「joining the completed lifecycle record sets」。归因断言本身有效，但「中断收割」前提未成立（真正的中断路径由 `test_parent_interrupt_aborts_all_children` 覆盖，而那个用的 provider 从不产出工作事件，所以「已产出事件在中被中断后仍归因完整」这一点无人验证）。建议：把 `HeldProvider`（park 型）与 `QuickProvider` 组合——部分子在中断前已产出事件、部分被 park，中断后断言收割集里每路 origin 完整且 `(origin, ts)` 唯一。

### S-8（P3）188 的排队预算决策被 208 反向修订，188 本体无修订注；同一测试名绑两个反语义场景

- 188 决策（`specs/shadow-188-subagent-parallel-fanout.spec.md:22`）：「超额排队……**排队时间计入该委托的 turn_timeout 预算**（186 排队计入预算的同型决策）」；场景（`:64-70`）「排队时间计入超时预算 …… 那么 委托按超时终止（**排队+运行合计超预算**）」，测试 `过滤: test_queue_time_counts_toward_timeout`。
- 208（`specs/shadow-208-*.spec.md:26-30`）把 `admission_from_context` 改为**仅排队限时**、运行预算只来自 `ChildBoundary.turn_timeout`，其场景「排队限时独立快失败」（`:170`）**明确写「修订：原「排队计时入运行预算」语义废止」**，且绑定**同一个测试名** `test_queue_time_counts_toward_timeout`。
- 实现与测试注释均已是 208 语义（`subagent/mod.rs:688`、`tests.rs:3474-3479`：「the queue budget … is a SEPARATE limit from the run … queue time no longer deducts」）。
- 但 `specs/shadow-188-*.spec.md` 全文**不含** 208/修订字样（`grep 修订|208` 零命中）。

即：188 仍以「确定性文本」陈述一个被废除的语义，且其场景绑定的测试断言的是**反语义**——按本仓的合约纪律（改动即原地修订 + 修订注），这是漏了一次修订注。建议：在 188 原地加修订条（引用 208 D1 与场景名），并把该场景的步骤文本改成现行语义（或标注为被 208 场景取代）。同类还需扫一遍：**209** 也引用了这两个场景名（`shadow-209-*.spec.md:27`、`:104`），其措辞需一并核对。

### S-9（P3）子代理前缀缺 `available_agents` 段，而 `task` 工具描述正指向它

`compose_child_prefix`（`subagent/mod.rs:930-955`）构造 `PromptLayers` 时把 `agents` 传 `""`（`:943`），`compose_system_prompt` 对空层整段省略（`prompt/mod.rs:211-224`），因此子代理的（唯一一次 latch 的）系统提示词里**没有** `<available_agents>` 段。而 `task` 工具的描述与入参 schema 都说「see the available_agents listing」/「dispatch a named agent from the available_agents listing」（`tooling/mod.rs:2467-2468`），父会话的提示词里由 `run.rs:2837/2870 agents_listing_layer` 提供了该段。

后果：**depth-1 子代理自己就能 spawn 孙代**（默认 `max_depth=2`，`child_registry_at_depth(spec, 1)` 保留 `task`），但它的 `task` 工具指向一个其提示词中不存在的清单——模型只能靠猜 agent 名或退回默认 spec。`agents_listing_layer` 本身对空切片返回空串（`prompt/mod.rs:424-426`），所以把子代理自己的 spec 目录传进去只会新增该段、不改变其它层；建议：把子代理自己的 spec 目录渲染进 `agents` 层（与父面同一 `agents_listing_layer` 单源），或把工具描述里对清单的指引改成非绑定措辞（描述是全局单一定义，须二择一）。

## 观察 / 待定夺（**不作为缺陷上报**，但建议定夺）

1. **指纹材料含日期**：`compose_child_prefix` 把 `date: self.clock.now().date_naive()` 进基线层，因此跨零点的同会话同名 spawn 会发 `SubagentCacheGuard`（`mod.rs:945`）。前缀确实变了，判定不算错，但会把「定义被热改」与「跨了午夜」混为一类告警——可考虑在告警文案/归因上区分。
2. **嵌套用量再聚合**：`aggregate_usage(&events)`（`:1662-1682`）对子代理 events 里的**所有** `TurnUsage` 求和，含其孙代的帧 ⇒ 子的 `SubagentUsage` 含孙代 token；孙代自己又发一条 `SubagentUsage`。设计文档 D6 写「孙代事件计入父回合聚合预算面」，方向一致，但审计面若将来要按行求和会重复计数——建议在 187/audit 侧显式写明「usage 行不可跨 depth 相加」。
3. **无 gate 的嵌入方不对称**：`RestrictedGate` 在 `parent = None` 时返回 `Deny`（`:208-224`），而父上下文 `permission == None` 时工具**直接放行**（`tooling/mod.rs:183-195` 的 `if let Some(gate)`）。SDK 嵌入方若不自带 `with_permission`，子代理比父更严（fail-closed，可接受），但值得在 026/148 写明这条不对称。
4. **158 措辞与 187 实现**：`specs/shadow-158-*.spec.md:92` 「子代理系统提示词由其 agent spec 承载，**不经主会话基线**」与 187 的实现（子前缀 = baseline + 定义正文 + 工具表，经 `compose_system_prompt`）存在字面冲突；187 已定决策是权威，158 缺一条修订注。
5. **项目指令不进子代理**：子前缀 `project_context: ""`（同 S-9 的层），因此处于 023/159（AGENTS.md 链）治理下的会话，其子代理看不到项目指令。设计文档 D7 的组合公式本就只列 baseline+定义+工具，但 D7 写于 023/159 落地之前——建议显式定夺「子代理是否继承项目指令」并落进 187/023 的条文。

## 通过的检查项（本次核对）

- **单源纪律**：`compose_child_prefix` 一处组装同时产出「子首回合系统提示词」与「指纹材料」（同字节），`TASK_TOOL_NAME` 常量贯通注册表过滤 / 指纹 / 工具错误面，`child_may_spawn` 一条准入规则驱动注册表过滤 + 指纹材料 + `child_runner_for` 三面（`test_depth_three_filtered` 在注册表与 context 两面同时断言），`DEFAULT_MAX_DEPTH` / `DEFAULT_SUBAGENT_CONCURRENCY` 从 `shadow-config` 派生（无孪生字面量）。
- **深度守卫**：`depth <= max_depth` 单规则；根循环恒 depth 1、子 depth 2、孙代注册表结构性失去 `task`（无错误路径），`child_context_for` 与注册表不会不一致（同一规则两处读取）。
- **预算与截断（097/105/113/208/209/215）**：报告预算 `SUBAGENT_TEXT_TOKEN_CAP - WRAPPER_RESERVE`（7900）与载荷 `RESULT_TOKEN_CAP`（1000）分账；纯 tool 轮独立 `ResultBudget` 回落（不当计数器，`saw_text_delta` 是**截断前**的判别式）；截断标记至多一枚且落报告投影尾部；`take_report_text` 单点计费有结构守卫（`test_tail_budget_charge_is_single_sited` 计数 `.take_report_text(` == 1、`charge_tail_budgets`/`tail_budgets` == 0）。
- **失败/中断收割（187/188/208/216）**：`run_gated` 的 select 在**已准入相位**内 race cancel ⇒ 记录存活；`FailedWithRecords` 让失败委托的 start/guard/载荷/usage/stop 一并进 sink；排队超时合成 `stop(ok:false)`（无 start，语义自洽）；216 的 `abandoned_stream_indices` 让停滞尝试的文本不进报告（`test_report_excludes_retry_abandoned_partial`）。
- **并发与顺序（188）**：`Semaphore` 构造期物化（`with_subagent_concurrency` 是替换而非 OnceLock 陷阱，`test_gate_override_applies_after_first_spawn`）；`TaskTool.self_bounded = true` 使外层 per-call 超时不掉 future；`test_concurrency_from_config` 用 in-flight 计数器（结构观测，非墙钟）断言闸=2；`test_fanout_fifth_queues` 断言不静默丢弃。
- **父上下文零子噪声（188）**：`test_parent_cache_stable_under_fanout` 读**真实请求字节**，断言 follow-up 请求逐字节扩展扇出回合的最后一相、追加集恰好是封顶结果、两子请求共享父前缀——这是本模块最强的缓存纪律证据。
- **落盘策略（187/211）**：`persists_mid_turn` 只放行 `Start/Stop/Usage/CacheGuard/Error/CacheBreakAlert`（origin 面），`test_session_log_summary_only` 走真磁盘断言会话文件只含三行摘要、不含子 delta。
- **权限边界（026/032/189）**：子注册表按 allow/deny 交集 + `main_agent_only` 结构性剔除（`test_subagent_restricted_excludes_askuserquestion`），`RestrictedGate` 对 `never` 一律 Deny、其余 defer 父 gate（只收紧不放松）。
- **代码纪律**：生产段零 `unwrap()/todo!()/unimplemented!()`、零 file 级 allow、零 `unsafe`；2 处 `#[expect]` 带 reason；`cargo clippy -p shadow-core --all-targets` 零警告；`cargo test -p shadow-core subagent` 107/107 通过。

## 与前序审核的关系（避免重复计功）

- `doc/review/shadow-core-agent.md`（2026-09-22）的 **AG-1** = 本报告 **S-1**，**AG-2** = 本报告 **S-2**，**AG-6**（`result_message` 死面 / 026 user 角色措辞过期）与 **AG-7**（ts 键与注释漂移）与本报告 S-2(c) 部分重合。本报告对 S-1/S-2 **独立复核**（逐行 + 追调用链），确认其在 HEAD **仍成立、未修**，并补了机制推导与「为什么既有测试不红」的定位；未把这些当新发现。
- `doc/review/shadow-core-tools.md` **TS-10**、`doc/review/shadow-core-prompt.md` **PR-6** 各有一条落在本模块文件内，本报告以 S-10/S-11 标注为跨引用，不重复展开。
- **本报告的新增内容**：S-3 ~ S-7（`tests.rs` 的测试有效性，本模块测试此前从未被单独审核）、S-8（188 合约漂移）、S-9（子代理前缀缺 agents 清单），以及观察区的 5 条待定夺。

## 建议优先级

1. **S-1 / S-2**（P1，生产可达）：S-1 影响面最大（五个入口、六份合约），修法与守卫测试见上；S-2 先修 relay 的 origin 覆写（一行判断），再把账本改为「插入即判 + 按 spawn 清理」，并补「嵌套 + live 双面同时激活」的唯一性守卫。
2. **S-4 / S-3**（critical 场景的测试无效）：S-4 的断言一行即可改成有效形态；S-3 需要真父循环 + 按 origin 分组 + ts/时长重建。
3. **S-5 / S-6 / S-7**（场景前提缺失）：panic 隔离与中断收割各自补一个真正制造前提的 fixture（与 `orchestrator` 的 panic 回填测试同型）。
4. **S-8 / S-9**：188 补修订注 + 场景措辞对齐（并核对 209 的引用）；前缀 agents 层二择一（渲染子 spec 目录 或 改工具描述措辞）。
5. 观察区 5 条建议各自定夺一次（多为「写进合约」而非改代码）。

## 附：复核方法与证据

```bash
# 模块测试（含 tests.rs 107 个）全绿，确认下述结论不是既有失败
cargo test -p shadow-core subagent            # 107 passed; 0 failed
cargo clippy -p shadow-core --all-targets     # 零警告
# 关键证据行（本报告逐条亲自核对过）
sed -n '1905,1930p' crates/shadow-core/src/subagent/mod.rs    # S-1 base 6 字段
sed -n '1096,1126p' crates/shadow-core/src/subagent/mod.rs    # S-2 relay 覆写
sed -n '1318,1350p' crates/shadow-core/src/subagent/mod.rs    # attribute_tail / renumber_tail（反规则 + 漂移注释）
sed -n '150,200p'   crates/shadow-core/src/agent/events.rs    # 三面投递账本
sed -n '2795,2832p;4149,4246p;5278,5360p' crates/shadow-core/src/subagent/tests.rs   # S-3/S-4/S-5
sed -n '3241,3252p;4839,4865p;5078,5157p' crates/shadow-core/src/subagent/tests.rs   # S-6/S-7
sed -n '20,24p;62,72p' specs/shadow-188-subagent-parallel-fanout.spec.md             # S-8
git log -S 'let mut base = ToolContext::new(context.cwd.clone()' --oneline -- crates/shadow-core/src/subagent/mod.rs   # S-1 来源方从未回补
git log -S 'child_context.ssh' --oneline -- crates/shadow-core/src/subagent/mod.rs    # 拷贝方在 124 R7 才加
```
