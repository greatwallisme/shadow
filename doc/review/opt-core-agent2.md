总体结论：
- 这版已经明显成熟很多，尤其在运行时稳定性、安全边界、异步 wake、输出限制、process group kill、bounded queue 这些工程点上，已经不是“原型式 hook runner”了。
- 但它依然未达到“完整、统一、可治理的 multi-agent runtime”状态。它更像“成熟的 hook runtime + 强约束执行层”，而不是“统一 runtime state + policy governance + budget / loop / audit”。
- 当前最核心的问题，不是功能缺失，而是治理抽象还不够完整，且这部分缺口最容易被“泛化式抽象”掩盖。

一、当前代码的优点

1. 事件与决策终于被集中治理了
- HookEvent 已经是明确的单一事件词表
- reachable_events / externally_produced_events 的职责划分也比较清晰
- allowed_decisions(event) 是单一事实源，这非常关键

这点本身就是前期的最大进步：从“散落的 if/else 语义”提升到了“统一决策矩阵”。

2. 运行时安全边界明显增强
在 runner.rs 中，run_process 已经具备：
- env_clear
- operational env seeds
- whitelist env inheritance
- vault resolution before spawn
- explicit SHADOW_* injection
- process group kill using TreeKillGuard
- output cap and truncation marker
- bounded in-flight and bounded rewake records

这些都说明现在已经不再只是“命令能跑”，而是“能稳住”。

3. Decision semantics 已协议化
从 HookDecision、HookStatus、HookAnnouncement、aggregate_decision、apply_decision 可以看出：
- 这版已经把 stdout announcement 变成了“协议输入”
- block / feedback / rewrite 已经不是自由描述，而是严格执行语义
- parse_announcement + decision_in_vocabulary + unknown decision warnings 都说明这一层已经非常明确

这属于工程成熟度的高点。

4. 异步与 wake 机制有明确边界
- AsyncRewake
- Rewakes
- HookRewakeNotice
- is_blocking_completion
- re-entry path 是可观察的
- bounded queue + tail truncation 也说明已经在处理 long-lived session 的压力

这比前期强很多。

二、当前代码的主要问题（这部分才是重点）

1. 运行时状态模型仍然缺失
现在的 HookContext 仍更加像“事件上下文”，而不是“runtime state”。

缺少的内容包括：
- session runtime state
- turn id
- agent id
- parent agent id
- active subagent state
- wake depth
- decision provenance
- budget snapshot
- loop flag / re-entry state

也就是说：现在有身份与上下文，但还没有完整状态对象。这个缺口会导致：
- wake 的来源不够明确
- 子代理和父代理治理边界不统一
- 审计链路断裂
- 预算无法精准计算

2. 仍然偏 event-driven policy，而不是 runtime governance
allowed_decisions(event) 已经很好，但它仍然是事件维度而不是 runtime 维度。

真正的治理型运行时应该是：
- event + role + trust + mode + runtime context -> decision permission

而当前代码仍歧路在：
- 只看 event
- 直接在 runner 中插入 policy-like logic
- 但没有统一的 policy object 和 role/trust model

这会导致：
- 未来很容易把类型差异和权限差异混在一起
- AI 很容易用“泛化抽象”把 event semantics 平铺掉

3. 预算管理还停留在“硬编码 cap”
当前存在的 cap 很好，但还是资源限制，而不是治理预算：
- REWAKE_RECORD_CAP
- IN_FLIGHT_CAP
- MAX_CONCURRENT_BACKGROUND_HOOKS
- CHILD_OUTPUT_CAP_BYTES
- REWAKE_NOTICE_CAP

这些都是“安全上限”，但不是“预算体系”。缺了：
- per-turn budget
- per-agent budget
- per-session budget
- wake budget
- reentry budget
- action budget
- explicit escalation response

也就是说，系统能“避免爆炸”，但还不能“在治理层解释为什么被拒绝”。

4. re-entry / loop guard 不够统一
当前代码里有：
- async wake
- rewake notice
- blocking completion detection

但没有统一的：
- wake dedupe key
- repeated wake detection
- loop depth rule
- parent-child wake provenance
- reentry classification

这意味着你们非常接近“唤醒系统”，但还没有完整的“loop governance”。

5. 审计链路仍然不够清晰
目前代码里有大量诊断和警告，但它仍然更像：
- log + warning
- classification message
- trace-like info

而不是一份结构化、统一的运行时审计记录。

缺失的关键对象：
- HookTraceRecord / HookExecutionTrace
- decision reason persisted
- output summary persisted
- budget reason persisted
- loop flag persisted
- session / agent / turn boundaries persisted

没有这些，后续很难做：
- root cause analysis
- replay
- agent behavior review
- compliance / audit
- operator debugging

6. 仍然有“泛化风险”
这是我最担心的一点：当前代码已经很强，AI 很容易把它改成一个通用 runtime 抽象，结果把关键 contract 把“打磨过的业务规则”压平。

最危险的地方在：
- allowed_decisions(event) 被 generic policy 替代
- HookDecision 语义被抽象成 generic result
- async wake 被抽象成 generic scheduler
- env clear 被“统一策略”替代
- output cap 被削弱为“普通裁剪”
- TreeKillGuard 被普通 timeout wrapper 替代

这类改动表面“更统一”，但会造成已经打磨过的 semantics 退化。

三、最应修改的点（按优先级）

P0：必修
1. 建立 runtime metadata 层，不做 generic policy 替代
- 增加 session_id / turn_id / agent_id / parent_agent_id / wake_depth / trace_id
- 但不要替换 allowed_decisions(event)
- 只做观察性增强，不改 decision semantics

2. 增加结构化 trace store
- HookTraceRecord
- 最少包含 event, hook label, kind, mode, decision, reason, exit_code, duration, output_summary, budget_exhausted, loop_detected
- bounded retention

3. 强制 lock contract tests
- block is sticky
- feedback accumulates
- rewrite only on pre_tool_use
- async_rewake remains non-blocking
- parse_announcement remains strict
- env whitelist remains strict
- timeout kill tree remains in place
- output cap remains enforced

P1：建议修正
4. 增加 re-entry dedupe / loop guard
- dedupe wake key
- max repeated wake count
- max loop depth
- classify loop instead of silently dropping

5. 增加 budget state
- per-turn budget
- per-agent budget
- per-session budget
- just reject or classify, not silently drop

P2：可以后做
6. role / trust / capability 只在明确需要时再做
- 先不要做 generic policy system
- 只在系统确实需要“不同 hook 权限”时，再加一层 guard

四、我对当前状态的最准确一句话评价

“当前代码已经改到了成熟工程化 runtime 的高度，但它还没有真正完成统一 governance runtime 的抽象；最关键风险不是功能不够，而是未来若被泛化重构，会把现有几条非常关键且辛苦打磨过的业务合同打散。”

五、最终建议

如果你们要继续推进，建议采用下面这条路线：

- 先锁住合同
- 再加 runtime metadata
- 再加 trace
- 再加 budget guard
- 再加 loop dedupe
- 最后才评估 role / trust / capability

不建议做“先抽象再补回归”的做法，因为这个仓库对 event semantics 和 execution semantics 的保守性要求非常高。

六、结论
当前代码整体上是“成熟的 hook runtime”，并且已经具备很强的工程性。  
但如果真正要往治理型 multi-agent runtime 走，最应该补的不是“更通用的 runtime 抽象”，而是：
- runtime metadata
- trace store
- budget guard
- loop guard
- contract lock tests

这几层才是最合适、最稳、最不容易退化的升级路径。


# 下面是“按当前代码最新状态”给出的修改建议清单。它是偏“工程落地版”，目标是保住现在已经很好的控制语义，同时继续增量增强。

一、必做项

1. 锁定现有 contract，不在本轮做大抽象
必须明确写进实现规则和 PR 说明：
- `HookEvent` 保持为已定义 event vocabulary，不做泛化
- `allowed_decisions(event)` 继续作为唯一 source
- `HookDecision` 四个 variant 语义不变
- `HookStatus` 的语义不变
- `AsyncRewake` 仍然非阻塞
- `parse_announcement` 仍然严格 JSON
- `env_clear` + whitelist 仍然强约束
- process group kill / timeout kill 仍然存在
- output cap / bounded queue / bounded trace 仍然存在

这一步是最关键的，因为它保证后续修改不把强约束删掉。

2. 增加 runtime metadata，不改变行为
建议在 `HookContext` 或对应执行对象里增加：
- session_id
- turn_id
- agent_id
- parent_agent_id
- wake_depth
- trace_id

这个元数据必须只是“观察信息”，不能替代 event semantics。  
也就是说：
- 不能让 runtime metadata 参与决定 event 的核心语义
- 只是记录、追踪和调试使用

3. 增加统一的 trace store
必须新增结构化 trace：
- HookTraceRecord
- 记录至少：
  - event
  - label
  - kind
  - mode
  - decision
  - reason
  - exit_code
  - duration
  - output summary
  - budget_exhausted
  - loop_detected

要求：
- bounded retention
- drop oldest
- 不影响 hook 行为
- 接口不改变原有 semantics

4. 增加 re-entry / loop guard
这是很必要的，不是“可选”。

新增：
- WakeKey
- LoopGuardState
- repeated wake detection
- max depth
- per turn dedupe

但注意：
- 只做 guard，不要改 event semantics
- 不能将 wake dedupe 变成“静默吞掉事件”
- 必须显式记录 loop_detected 或 rejected reason

5. 加强 budget classification
不要简单加 “超预算就忽略”，而要显式分类：
- budget_exhausted
- loop_detected
- rejected_by_budget
- rejected_by_policy

这样对后续调试非常重要。

二、建议项

1. 在 HookExecution 中增加 execution metadata
建议在 `HookExecution` 中增加字段：
- started_at
- ended_at
- runtime_meta
- trace_ref
- policy_reason
- budget_reason
- loop_reason

这样能说明：
- 这次 hook 是怎么跑完的
- 为什么是 block / rewrite / feedback
- 是否因为预算或 loop 被拒绝
- 下游是否应该拿 trace 做 replay

2. 增加 runtime 调用链的 event id 记录
加入：
- execution_id
- turn_id
- call_chain_id
- wake_origin

这样有助于区分：
- 主 agent 原生决策
- 子代理 wake
- async_rewake after completion
- retry or loop path

3. 让 trace 存储支持 bounded cap
建议：
- max trace entries 例如 1024 / 2048
- drop oldest
- output summary should be truncated
- trace should be cheap and fixed-size

这部分非常重要，否则 trace 本身会变成一个新的资源爆炸点。

4. 增加一个最小的 rejection classification
建议增加 explicit classification，不要只靠 generic warning：
- `RejectedByBudget`
- `RejectedByLoop`
- `RejectedByPolicy`
- `RejectedByCapability`

这样后续审计和 operator debug 很容易看懂。

三、不做项

以下内容在当前版本建议不要做，至少不要在本轮做：

1. 不要一上来做全局 generic policy system
- 不要直接加 full-fledged HookRole / HookTrustLevel / PolicyGate
- 不要让 `allowed_decisions(event)` 被 generic policy 彻底替换

理由很简单：
- 当前代码里 event semantics 已经非常明确
- 不需要在这个项目中用 generic policy 把它先抽象掉
- 这样做的风险很高，容易把 contract 变平

2. 不要做“统一 runtime controller”
不要把 runner 直接变成所有行为的总管。  
原因：
- runner 现在已经很大
- 但真正需要的，是增量补齐 metadata / trace / guard，不是把 runner 做成 generic runtime broker

3. 不要在本轮“先抽象再补回归”
这个项目最容易被 AI 做成：
- 抽象一层 runtime
- 把原有强 contract 换成 generic 容器
- 然后说“兼容”
- 但实际上 semantics 退化

这一点必须禁止。

4. 不要在本轮重写 HookDecision / HookStatus 语义
- 不能把 `Feedback` 抗压成普通 string
- 不能把 `Rewrite` 拆成 generic patch
- 不能把 `Block` 改成 soft result
- 不能让 `AsyncRewake` 变成同步等待

四、具体代码落地建议

1. 在 `event.rs`
增加，但保持最小：
- `HookRuntimeMeta` 相关类型，放在 event.rs 或新 file 的顶部
- 不要替换 `allowed_decisions`
- 只追加辅助 API，例如：
  - `decision_reason_for(event, status)`
  - `traceable_decision(event, status)`
  - `event_meta_summary(event, context)`

不要新增大一套 generic policy API。

2. 在 `runner.rs`
新增这些结构，且保证它们只做记录和 guard：
- `HookTraceRecord`
- `LoopGuardState`
- `WakeKey`
- `BudgetState`
- `TraceStore`
- `BudgetGuard`
- `LoopGuard`

新增方法：
- `record_trace()`
- `take_trace()`
- `check_budget()`
- `check_loop()`

这部分不应改变：
- `interpret()`
- `aggregate_decision()`
- `apply_decision()`
- `run_process()`
- `run_sync()`
- `dispatch_async()`
- `parse_announcement()`

3. 在 dispatch 入口先做 guard，不改 semantics
建议：
- 在 `HookRunner::run()` 里先判断:
  - trace can record
  - budget ok
  - loop okay
- 然后才执行 hook
- guard only affects scheduling, not hook meaning
- 不在这里做 generic policy 整改

4. 在 trace store 里必须能观察：
- event
- hook label
- mode
- decision
- reason
- exit_code
- duration_ms
- budget_exhausted
- loop_detected

五、审查标准

这一轮审查时，应该重点看：

1. 是否保留了所有原语义
- block sticky
- feedback accumulate
- rewrite pre_tool_use only
- async wake non-blocking
- strict parse
- bounded output
- bounded in-flight
- bounded rewake

2. 是否增量增强而非改写
- metadata added
- trace added
- budget guard added
- loop guard added
- no replacement of core semantics

3. 是否有 contract lock tests
- 这些 tests 是否存在
- 判断是否能证明行为未回退

4. 是否有防止 generic abstraction 的设计
- 没有全局 policy abstraction
- 没有让 event semantics 被 generic runtime 覆盖
- 没有重写 decision logic

六、最终结论

当前代码已经很成熟，最大的风险不是“功能不够”，而是“为了统一性而抽象过头”。  
因此这一轮的修改目标应该是：

- 保持现有 contract
- 只增强 runtime metadata / trace / budget / loop guard
- 不做大重构
- 给出 contract lock tests

这个方向最符合当前代码的真实状态，也最不容易在 AI 编写中出现“简化退化”。
