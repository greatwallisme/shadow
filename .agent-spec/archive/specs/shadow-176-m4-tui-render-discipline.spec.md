spec: task
name: "shadow-176-m4-tui-render-discipline"
inherits: project
tags: [m4, review-fix, cli, tui, performance, done]
depends:
  - shadow-149-m4-tui-live-event-bus
  - shadow-155-m4-session-log-delta-consolidation
  - shadow-169-m4-approval-dialog-reliability
  - shadow-175-m4-live-bus-lagged-visibility
estimate: 1d
---

## 意图

治理 mid-turn 交互循环的渲染纪律（2026-08-30 审批调研实证的 B6，用户实测 CPU 占用
12%+ 的第一嫌疑）：现状循环头每消费一个事件执行一次全量 `terminal.draw`
（interactive.rs:1641-1645），单回合流式 delta 上千个 = 流式期间每秒数百次全屏渲染，
而人眼与终端只需要 100ms 量级的呈现节律。本合约把重绘从「每事件」改为「脏标记 +
唤醒类别调度」：流式事件只标脏、由 ticker 量化呈现；输入/审批通知/回合完成/resize
仍即时呈现。只动渲染调度，不动事件消费、持久化（155 的 flusher 节律不变）与渲染
内容（renderer.draw 本体不变）。

同合约顺带根治 ctx 时效（用户 findings「TUI」节：状态栏 ctx 信息每轮结束才更新；
2026-08-31 由 177 展开卡取舍定夺「ctx 时效归 176」）：`refresh_stats` 需要 `&agent`
读消息估算，而 mid-turn 的 `run` future 持有 `&mut agent`，ctx% 结构上无法中途刷新。
修复 = core 在消息存储结构变更处发布免借用快照（Arc 原子对），CLI mid-turn 从快照
读 ctx 占用并走 tick 类脏路径呈现；估算算法仍是 `estimate_tokens_messages` 单源，
回合完成臂的全量 `refresh_stats`（cache_hit 等诊断面）语义不变。

2026-09-10 用户变更（原地修订）：cache_hit 诊断面同样中途刷新。用户报告 hit
读数整回合冻结、刷新观感迟滞。修复 = core 侧新增 `HitRateSnapshot` 原子句柄
（镜像 CtxSnapshot 形态：`Arc<(AtomicU64, AtomicBool)>`，tenths-of-a-percent
+ 存在位），在每次 `cache_diagnostics.record` 后发布稳态命中率（诊断器仍是
唯一计算单源，快照只是发布通道）；CLI 在 pin `run` 前克隆句柄，ticker 臂与
ctx 快照同读。ctx 的 phase 边界跳变维持不变——流式文本与工具执行期间消息
存储不增长，快照无新值可发布，属 181 单源纪律的刻意设计。

## 已定决策

- **实现先决条件（用户 2026-08-30 定夺）：归因探针基线先行落盘，未跑探针不得开始
  实现**。探针形态：pty e2e 基线灌一条合成流式回合，量三态（空闲挂机 / 回合内静默 /
  流式突发）的进程 CPU 与 draw 次数，现状基线记入 findings.md 后本合约才进入实现；
  实现完成后同法复测对照闭环。理由：B6 是「第一嫌疑」非已证因果（12% 从未 profile，
  测量态未知），若探针显示空闲态也高 CPU 则 B6 无罪、本合约暂停转向真凶调查。
  **状态（2026-08-31）：基线已落盘 findings.md——release 实测空闲 1 tick/0 写调用
  （空闲无罪，合约继续）、回合内静默 8 tick + 400 次写（ticker 无条件画实锤）、
  流式突发 106 tick/4s + 3589 次写（≈900 画/s，每事件一画定罪；≈27% 单核与用户
  12%+ 观感吻合）。先决条件已满足。**
<!-- lint-ack: decision-coverage — 流程门禁（先决条件），非代码行为，无可绑定的机械场景；违反它表现为实现顺序错误，由评审与 findings 基线记录核查 -->
- ctx 占用中途刷新的数据源 = core 发布的免借用快照：`AgentLoop` 持有
  `Arc<AtomicU64>` 对（used_tokens, window_tokens），在消息存储每次结构变更后
  （turn 起始 prune/交替修复、compaction、lazy 注入、todo 提醒、assistant 阶段
  落盘、工具结果回填、失败占位）以 `estimate_tokens_messages` 现值 + budget 窗口
  发布；估算算法仍是 `shadow_core::compaction::estimate_tokens_messages` 唯一单源
  （快照只是它的发布通道，不引入第二套估算）。CLI 在 pin `run` 前克隆快照句柄，
  mid-turn 从句柄读值，回合完成/空闲路径的 `refresh_stats` 同改从快照读
  used/window（单一消费源），cache_hit 等诊断面仍在回合完成时全量刷新
  （2026-09-10 修订：cache_hit 改为经 HitRateSnapshot 快照中途刷新，见上）
<!-- lint-ack: decision-coverage — 由消息增长发布快照场景覆盖 -->
- 稳态命中率中途刷新（2026-09-10 修订）：`HitRateSnapshot` 持有
  `Arc<(AtomicU64, AtomicBool)>`（tenths-of-a-percent 0..=1000 + 存在位，
  None 表示尚无稳态数据），发布点=每次 `cache_diagnostics.record` 之后与
  `clear_session`（归零复位）；显示层一位小数渲染由 UiStats 侧消费时完成
<!-- lint-ack: decision-coverage — 由 hit-rate 快照发布与 ticker 消费场景覆盖 -->
- ctx% 的 mid-turn 呈现节律 = tick 类：快照值变化置脏，由 ticker 量化呈现
  （≤10 次/秒），不逐 delta 画 footer；键入/审批/完成等即时类不因本决策改变
<!-- lint-ack: decision-coverage — 由中途 tick 刷新 stats 场景覆盖 -->
- 流式期间 activity 动画（131 的 tick 职责：spinner 帧与 elapsed 秒标签）按 tick
  频率继续呈现（≤10 次/秒，与现状同频非回归）；审批弹窗打开期间遵循「挂起期间
  零重绘」场景——动画冻结（弹窗为模态，冻结可见可接受）
  （2026-09-01 原地修订——实测缺陷：**无事件回合（长 bash 执行）期间 elapsed
  计时被 dirty 门冻住**（`run Ns` 卡死被误读为程序挂死）；本决策的冻结豁免
  仅限「弹窗模态」场景，运行中回合不在豁免内。修订后 tick 臂 advance 无条件
  执行，绘制仍守 DrawIfDirty——豁免面精确回到 `model.approval.is_some()`。
  tmux 实机验证：sleep 12 期间 header 3s→7s→11s 持续推进）
<!-- lint-ack: decision-coverage — 由 ticker 脏时才画与挂起期间零重绘场景共同覆盖；计时推进由 test_render_activity_frame_sequence_golden 动画臂与 tmux 实测共同钉 -->

- 渲染调度纯函数化（沿 key_router 先例）：`RenderPolicy` 决定每类唤醒是否立即重绘——
  `Ticker`（100ms tick）：仅脏时画（`DrawIfDirty`）；`TurnEvent`（流式事件批量排空
  后）：只标脏（`MarkDirty`）；`Input`（键入/粘贴/resize）/ `ApprovalNotify`（169
  通知臂）/ `RunDone`（回合完成）/ `Transient`（bang 命令等一次性完成路径）：
  `DrawNow`。表驱动单测钉死全类别映射
<!-- lint-ack: decision-coverage — 由唤醒类别映射/流式只标脏场景覆盖 -->
- 流式事件批量排空：tokio 1.53.1 的 broadcast **无 `recv_many`**（已核实
  src/sync/broadcast.rs 仅有 `recv`/`try_recv`），turn_rx 臂改为 `recv().await` 首事件
  + `try_recv()` 循环排空（每唤醒至多 `DRAIN_BOUND = 64` 个，防超长排空饿死输入臂），
  逐个 apply + flusher.push（持久化语义不变），排空后统一一次调度决策
<!-- lint-ack: decision-coverage — 由批量排空单次唤醒场景覆盖 -->
- mid-turn 循环头的无条件 draw（interactive.rs:1645）删除，改由调度决策；ticker 臂
  （interactive.rs:1781）的无条件 draw 改 `DrawIfDirty`——ask 挂起期间（回合停、无
  事件、无按键）重绘归零，空闲等待零渲染；空闲循环（interactive.rs:1239）与瞬态
  路径（1485/1546）不在本轮范围（空闲事件率是键入级、瞬态是一次性完成，均无
  每-事件-一画问题）
<!-- lint-ack: decision-coverage — 由挂起期间零重绘/ticker 脏时才画场景覆盖 -->
- CPU 目标的机械代理断言 = 重绘次数上限：流式突发期间重绘频率 ≤ ticker 频率
  （10 次/秒），不以 CPU 百分比作 CI 断言（不可确定性复现）
<!-- lint-ack: decision-coverage — by 突发期间重绘不超 tick 频率场景覆盖 -->
- 呈现延迟边界：流式内容首帧可见 ≤ 一个 tick（100ms）；即时类（键入回显、审批弹窗
  开/关）保持现状毫秒级（DrawNow）——键入回显不得退化为 tick 级
<!-- lint-ack: decision-coverage — by 键入即时回显不退化场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（mid-turn 循环：turn_rx 臂批量排空 + 调度
  决策 + 循环头/ticker 臂 draw 改造 + RenderPolicy 纯函数及其表驱动测试）
- crates/shadow-core/src/agent/mod.rs（ctx 快照句柄字段 + 发布点 + 只读访问器；
  发布点只读消息存储与 budget，不改任何消息语义）
- specs/shadow-176-m4-tui-render-discipline.spec.md（本合约）

### 禁止做
- 不改 shadow-tui 的 renderer.draw / 渲染内容 / 布局（纪律只在循环调度层）
- 不改 155 的 flusher 节律与持久化语义（flusher.push 照旧逐事件）
- 不改 event bus 容量与消费顺序语义（Lagged 处理属 175，本合约不重复处理）
<!-- lint-ack: precedence-fallback-coverage — 本合约无 precedence/fallback 链：该条是排除性禁令（175 的职责边界），非有序回退行为，无链可验 -->
- 不改审批通知臂的即时性（169 已定 DrawNow 类，本合约只消费该类别）
- 不动空闲循环与瞬态路径的 draw（无缺陷，避免范围蔓延；空闲循环的
  refresh_stats 消费源改走快照属接线面非调度面，允许）
- 不引入新依赖
- 不在 shadow-protocol 增补事件词汇表：ctx 快照是进程内共享面，不是 wire
  事件（回合边界外的 usage 真值仍只经 TurnUsage/TurnCompleted 事件，150
  单源纪律不破）

## 完成条件

### Rule: render-scheduling — 唤醒类别决定重绘时机

场景: 唤醒类别映射表（critical）
  标签: critical
  测试:
    过滤: test_render_policy_wake_kind_table
    层级: 单元
  假设 RenderPolicy 纯函数与全部唤醒类别（含 175 的 Lagged 分支归属 TurnEvent 类）
  当 表驱动逐类别求值
  那么 Ticker→DrawIfDirty、TurnEvent→MarkDirty、Input/ApprovalNotify/RunDone/Transient→DrawNow

场景: 流式突发只标脏
  测试:
    过滤: test_streaming_burst_marks_dirty_without_immediate_draw
    层级: 单元
  假设 mid-turn 循环处于流式突发
  当 单次唤醒排空一批 delta
  那么 该唤醒不产生 terminal.draw（仅置脏）且脏标记为真

场景: ticker 脏时才画（critical）
  标签: critical
  测试:
    过滤: test_tick_draws_only_when_dirty
    层级: 单元
  假设 连续两个 tick 到达
  当 第一个 tick 时脏、第二个 tick 时无新事件
  那么 仅第一个 tick 重绘

场景: 挂起期间零重绘
  测试:
    过滤: test_no_redraw_while_ask_parked_idle
    层级: 单元
  假设 ask 挂起（回合停、无流式事件、无键入）且弹窗已呈现
  当 多个 tick 连续到达
  那么 零次 terminal.draw

场景: 键入即时回显不退化（critical）
  标签: critical
  测试:
    过滤: test_keypress_draws_immediately
    层级: 单元
  假设 mid-turn 循环运行中
  当 键入事件到达
  那么 该唤醒立即重绘（不经 tick 等待）

场景: 审批通知即时呈现
  测试:
    过滤: test_approval_notify_draws_immediately
    层级: 单元
  假设 mid-turn 循环运行中
  当 169 的 Opened/Closed 通知到达
  那么 该唤醒立即重绘（弹窗开/关当帧可见）

### Rule: batch-drain — 批量排空与输入不饿死

场景: 批量排空单次唤醒（critical）
  标签: critical
  测试:
    过滤: test_batch_drain_applies_pending_events_single_wake
    层级: 单元
  假设 turn_rx 积压 200 个事件
  当 该臂唤醒一次
  那么 至多 DRAIN_BOUND(64) 个事件被 apply 且控制权回到 select（可被键入臂抢占）

场景: 超长排空不饿死键入
  测试:
    过滤: test_drain_bound_keeps_input_arm_responsive
    层级: 单元
  假设 流式事件持续到达且期间用户键入
  当 排空循环执行
  那么 每批至多 DRAIN_BOUND 个后让出、键入在下一唤醒被服务（无跨批独占）

场景: 排空与持久化语义不变
  测试:
    过滤: test_drain_keeps_flusher_push_per_event
    层级: 单元
  假设 一批事件经排空路径
  当 逐个 apply
  那么 每事件恰好一次 flusher.push（155 节律不变）

### Rule: ctx-snapshot — ctx 占用中途时效（用户 findings 转入）

场景: 消息增长发布快照
  测试:
    过滤: test_message_growth_publishes_snapshot
    层级: 单元
  假设 一个 AgentLoop 快照句柄已被外部克隆
  当 回合内 assistant 消息落盘（或 compaction/注入等任一存储变更点）后
  那么 句柄可免借用读到新的 used/window（estimate_tokens_messages 现值），
       且 mid-turn 持有 &mut agent 期间该读取不产生借用冲突

场景: 中途 tick 刷新 stats
  测试:
    过滤: test_midturn_tick_refreshes_ctx_stats
    层级: 单元
  假设 mid-turn 循环持有快照句柄且快照 used 已增长
  当 ticker 唤醒
  那么 model.stats.ctx_used/window 从快照更新（估算值与 refresh_stats 同源）
       且本次唤醒产生一次 draw（stats 变化即脏）

场景: 快照估算与 refresh_stats 同源
  测试:
    过滤: test_snapshot_matches_refresh_stats_estimate
    层级: 单元
  假设 任一时刻
  当 对比快照 used 与 estimate_tokens_messages(agent.messages())（回合外读）
  那么 两者相等（快照不引入第二套估算）

场景: usage 记录发布命中率快照（2026-09-10 修订）
  测试:
    过滤: test_usage_record_publishes_hit_rate
    层级: 单元
  假设 一个 AgentLoop 命中率快照句柄已被外部克隆且尚无稳态数据
  当 回合产出 provider usage 帧并经 cache_diagnostics.record 记账后
  那么 句柄免借用读到 tenths-of-a-percent 稳态率（与
       steady_state_hit_rate 同源舍入），无稳态数据时读 None

场景: ticker 中途刷新命中率（2026-09-10 修订）
  测试:
    过滤: test_ticker_midturn_refreshes_hit_rate
    层级: 单元
  假设 mid-turn 循环持有命中率快照句柄且回合已发布新的稳态率
  当 ticker 唤醒
  那么 model.stats.cache_hit 从句柄更新（tenths 单位，与
       refresh_stats 同源）且 stats 变化使本帧置脏


### Rule: burst-rate — 突发期间重绘频率受控

场景: 突发期间重绘不超 tick 频率（critical）
  标签: critical
  测试:
    过滤: test_burst_renders_at_most_tick_rate
    层级: 集成
  假设 单回合灌入 ≥1000 个流式 delta 且计时窗口 ≥1s
  当 mid-turn 循环消费全程
  那么 重绘次数 ≤ 11（tick 频率 10/s + 完成即绘 1 次）
  并且 全部内容最终可见（无丢帧类缺失）

场景: 首帧呈现延迟边界
  测试:
    过滤: test_first_delta_visible_within_one_tick
    层级: 集成
  假设 流式首事件在 t0 到达
  当 调度运行
  那么 首帧重绘不晚于 t0+100ms（一个 tick 内）

### Rule: failure-paths — 调度异常路径

场景: 排空中通道关闭（失败路径）
  测试:
    过滤: test_drain_survives_channel_close
    层级: 单元
  假设 批量排空进行中 turn_rx 所有 sender 已 drop
  当 try_recv 返回 Closed
  那么 排空立即结束（不 panic 不死循环）且已收事件全部 apply

场景: 排空遇 Lagged 让位于 175 处理（失败路径）
  测试:
    过滤: test_drain_defers_lagged_to_175_semantics
    层级: 单元
  假设 排空中 try_recv 返回 Lagged(n)
  当 该批排空结束
  那么 本合约调度层不吞 n（notice 与游标语义移交 175 场景断言）且循环继续

场景: 绘制失败不破坏循环（失败路径）
  测试:
    过滤: test_draw_error_keeps_loop_alive
    层级: 单元
  假设 terminal.draw 返回 Err
  当 调度执行 DrawNow
  那么 错误按既有 `?` 语义传播退出（不 panic）且脏标记清位（下轮不重复补画）

## 排除范围

- 空闲循环与瞬态路径（1485/1546）的 draw 改造（无每-事件-一画缺陷）
- 归因探针本体（属实现先决条件，基线记录落 findings.md，非合约场景）
- 渲染内容/布局/差异化渲染（ratatui 内部 diff 已有，本合约只在调度层）
- Lagged 通知与游标重同步（175 范围）
- 审批视图渲染本体（169 范围）
