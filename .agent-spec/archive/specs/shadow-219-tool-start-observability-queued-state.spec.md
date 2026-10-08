spec: task
name: "shadow-219-tool-start-observability-queued-state"
inherits: project
tags: [feature, protocol, core, tui, contract, observability, done]
depends: [shadow-216-stream-idle-retry-and-window-raise, shadow-151-m4-timeline-merge-tool-visibility, shadow-067-m1r7-interrupt-behavior]
estimate: 1d
---

## 意图

处置 bug.md BUG-3 与 BUG-4：整批 tool_call 在批次开跑前落盘、整批 tool_result 收齐
后落盘，事件无 per-tool 起止与耗时——bug.md 实测 192.77s 双工具批无法从日志归因到
单个工具（glob 约 73 秒 + bash 撞 120 秒超时被杀，两条结果仅差 11 微秒属批量落盘
假象）；TUI 侧所有 live 卡共用同一闪烁字形，排队中的调用（barrier 未放行）与真正
执行中的调用无法区分，73 秒排队期卡片假跑。本合约补 per-call 起跑事件与耗时字段，
TUI 增加 queued 状态档。

> 2026-09-22 评审修订（9504392 清偿轮，原地）：cancel 臂 grace 子 select 的
> outcome 完成面补齐两条出口排水（live 尾巴 + `tool_call_started` 排水）——该脸
> 原会静默丢弃宽限窗内完成调用的 started 记录，破坏「恒先于同调用 `tool_result`」
> 配对与 exactly-one 不变量。发射点、计时单源与 TUI 三态语义均不变。

## 已定决策

- 新事件 `tool_call_started`：字段 `call_id` 与 `tool_name`；envelope `ts` 即起跑
  时刻；仅标记真正起跑，不做生命周期假设
- 发射点单源：orchestrator 内 per-call 真正起跑——并行段在 permit 到手后的任务体内
  发射，barrier 调用在起跑前发射；unknown-tool 与 hook 拒绝调用不发射（从未起跑）
- 发射通道：orchestrator 经 mpsc 通道送达 turn，turn select 循环新增一臂消费；
  biased 顺序保证 `tool_call_started` 恒先于同调用 `tool_result` 落盘
- 耗时字段：`tool_result` 增 `duration_ms`（u64，additive，缺席不序列化）；计时单源
  在 orchestrator 的 per-call 执行包裹内，不含排队等待；hook 拒绝、unknown、
  interrupted 回填无耗时
- 词汇表 v22：`CURRENT_SESSION_VERSION` 21→22，EVENT-line-only 加法、header 恒等；
  `shadow-contract` 迁移步 + shipped changelog 双登记；版本史注释与断言锁步
  <!-- lint-ack: decision-coverage — 由 v22 双登记与往返无损 场景承载（登记+roundtrip），matcher 对跨行决策词切分不稳 -->
  <!-- lint-ack: observable-decision-coverage — 可观测面即该场景的会话文件写入重读往返，同场景承载 -->
- hook 面零新增：`tool_call_started` 不派发任何 hook 事件（163 dispatch 表记 None）——
  起跑是帧级记账非生命周期边界
- TUI 状态档：queued（收到 `tool_call` 未收到 started）/ running（收到 started 未收到
  result）/ 终态（result 或回合归档）；queued 卡渲染静态 `◌` 不闪，running 卡维持
  现有闪烁；回合终态归档把 queued 一并退静态
- 耗时呈现：结果卡头行尾追加耗时段，`duration_ms` ≥1000 显示一位小数秒、<1000 显示
  毫秒整数；字段缺席不显示耗时段
- resume 面：旧会话（v21 及更早）无 started 事件，卡片按 queued 折叠；resume 归档
  把 queued 与 running 一并退静态，重放后均不闪
- 中断救援面兼容：已起跑调用的 started 事件保留（诚实记录确实起跑过），未完成回填
  interrupted 无耗时

## 边界

### Allowed Changes
- crates/shadow-protocol/src/**
- crates/shadow-contract/src/**
- crates/shadow-core/src/agent/turn.rs
- crates/shadow-core/src/tools/orchestrator.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-tui/src/render/**
- specs/shadow-219-tool-start-observability-queued-state.spec.md

### Forbidden
- 不改 067 barrier 串行语义与并行分段规则
- 不改批次结果回填顺序与 197 witness 救援语义
- 不新增 hook 事件面
- 不给 `tool_call` 事件本身加字段或拆成两态

## 完成条件

<!-- lint-ack: bdd-rule-grouping — 16 场景平铺为发射/计时/TUI/迁移四族直读结构，无 capability 提升计划 -->
<!-- lint-ack: output-mode-coverage — file-output 模式由 v22 双登记与往返无损 场景承载（会话 JSONL 文件写入后重读），无其他文件输出面 -->

场景: started 恒先于同调用结果落盘（critical）
  测试:
    过滤: test_tool_call_started_precedes_result
    层级: 单元
  当 双调用批次含 barrier 调用
  那么 每个调用的 `tool_call_started` 事件序先于其 `tool_result`

场景: 并行段起跑发射
  测试:
    过滤: test_parallel_segment_calls_emit_started
    层级: 单元
  当 并行段内多个并发安全调用执行
  那么 每个真正起跑的调用恰获一条 `tool_call_started`

场景: barrier 调用起跑发射
  测试:
    过滤: test_barrier_call_emits_started
    层级: 单元
  当 非并发安全调用单独执行
  那么 起跑前恰获一条 `tool_call_started`

场景: hook 拒绝调用零 started
  测试:
    过滤: test_hook_denied_call_never_started
    层级: 单元
  假设 pre_tool_use hook 拒绝某调用
  当 被拒批次的执行与回填完成
  那么 该调用零 `tool_call_started` 且结果无 duration_ms

场景: unknown tool 零 started
  测试:
    过滤: test_unknown_tool_never_started
    层级: 单元
  当 批次含未注册工具名
  那么 该调用零 `tool_call_started`

场景: duration 计时与缺席面
  测试:
    过滤: test_tool_result_duration_present_and_absent
    层级: 单元
  当 正常调用完成且另一调用被 hook 拒绝
  那么 前者 `duration_ms` 大于零且后者事件无该字段

场景: v22 双登记与往返无损（critical）
  测试:
    过滤: test_session_version22_registration_and_roundtrip
    层级: 集成
  当 v22 会话写入后重读
  那么 迁移表登记 22 且往返无损

场景: 旧版文件照读
  测试:
    过滤: test_v21_file_loads_under_v22
    层级: 集成
  当 v21 会话文件在 v22 读取器下加载
  那么 全部事件逐字保留

场景: started 不触发 hook
  测试:
    过滤: test_tool_call_started_no_hook_face
    层级: 单元
  当 `tool_call_started` 事件经过派发表
  那么 不产生任何 hook 面

场景: started wire 形状
  测试:
    过滤: test_tool_call_started_wire_shape
    层级: 单元
  当 `tool_call_started` 序列化
  那么 内标签为 tool_call_started 且含 call_id 与 tool_name

场景: queued 转 running
  测试:
    过滤: test_tui_started_fold_flips_card_to_running
    层级: 单元
  假设 卡片已由 `tool_call` 折叠为 queued
  当 started 折叠到达
  那么 卡片转 running 且闪烁生效

场景: queued 静态 running 闪烁（critical）
  测试:
    过滤: test_tui_queued_card_static_marker_while_running
    层级: 单元
  假设 回合活动中一卡 queued 一卡 running
  当 绘制该活动回合的工具卡头行
  那么 queued 卡头行恒静态 `◌` 且 running 卡头行闪烁

场景: 耗时呈现秒与毫秒
  测试:
    过滤: test_tui_duration_render_seconds_and_millis
    层级: 单元
  当 结果卡分别带 1500 与 870 的 duration_ms
  那么 头行耗时段分别显示 1.5s 与 870ms

场景: 无耗时字段不显示
  测试:
    过滤: test_tui_absent_duration_not_rendered
    层级: 单元
  当 结果卡无 duration_ms
  那么 头行不含耗时段

场景: 回合终态 queued 卡归档
  测试:
    过滤: test_tui_turn_end_archives_queued_cards
    层级: 单元
  当 回合结束归档触发
  那么 queued 卡退静态且不再随任何时钟闪动

场景: resume 旧会话 queued 卡归档
  测试:
    过滤: test_tui_resume_archives_queued_cards
    层级: 单元
  当 重放无 started 事件的旧会话
  那么 queued 卡经归档后不闪

场景: grace 完成臂 started 保留
  测试:
    过滤: test_cancel_grace_completion_keeps_started_records
    层级: 单元
  当 中断宽限窗内批次完成
  那么 已执行调用恰有一条 `tool_call_started` 且先于其 `tool_result`
