spec: task
name: "子代理预算/收割/结果三缺陷修复：整轮预算与 exec 超时解耦、全失败面收割、结果预算文本优先分账"
inherits: project
tags: [subagent, timeout, result-budget, observability, done]
depends: [shadow-105-m3-subagent-result-budget-fallback-discriminator, shadow-187-subagent-attribution-observability, shadow-188-subagent-parallel-fanout]
estimate: 1d
---

## 意图

修复 subagent 运行面三缺陷（全部实机取证：会话日志两次委派，一次 119s 超时 rounds/tokens
全零，一次 7270 completion token 报告被抹成 21 字符开场白且 ok:true 无标记）。D1：子代理
整轮预算不再借用 `[tools] exec_timeout_secs`（默认 120s）充当总闸——默认无界（对齐父会话
`[agent] turn_timeout_secs` 默认 0=无界与 CC 无总闸模型），上限走新键 opt-in；orchestrator
外层 per-call 超时对 task 工具豁免（definition 级自限时旗标，禁工具名匹配），否则外层 120s
掉 future 会把 188-F1 关掉的记录丢失形态从后门重演。D2：187 的中断收割保证扩展到全部失败
面——内部超时、通用错误、deadline 均收割 `child.last_events`，deadline 改经子循环内部
turn_timeout 重装余量（外部 tokio::timeout 掉 run_turn future 会跳过终局化段，last_events
留存的是上一轮残影）。D3：结果预算按载荷类分账——文本（最终报告）优先且预算独立放大，
工具载荷维持 1000 token 上限；截断标记双面一致。本合约含对 105 冻结条款与 187 收割保证
范围的显式修订条；两条禁止做（被抹文本不许新预算回落、事件面注入面不许漂移）原样保留并
适用新机制。

## 已定决策

- D1 预算解耦（场景 `子代理整轮预算默认无界`/`排队限时独立快失败`）：`admission_from_context`（ctx.timeout − QUEUE_ADMISSION_GRACE）改为**仅排队
  限时**——并发闸等待超过它即快失败带记录（188-F3 机制原样），排队耗时不再从运行预算扣减；
  运行预算只来自 `ChildBoundary.turn_timeout`，默认 `None`=无界，逐步有界兜底=每请求
  STREAM_IDLE_TIMEOUT 30s + 每命令 exec 超时。可观测面=场景 `子代理整轮预算默认无界`
  与 `排队限时独立快失败`
- D1 新配置键：`[agent] subagent_turn_timeout_secs`（0=显式无界，与父键同一拼法），进
  `SessionLimits.subagent_turn_timeout`；`child_boundary_from` 与 SDK `new_with_limits`
  改喂新键；`[agent] turn_timeout_secs` 回归父循环专用（行为变更：原经 child_boundary_from
  下放子代理的语义移除）
- D1 orchestrator 豁免：`ToolDefinition` 新增 `self_bounded: bool`（def() 助手默认 false），
  TaskTool 置 true；orchestrator 外层 `tokio::time::timeout` 分支条件追加该旗标——与
  block/ask_gated/parks_on_operator 豁免臂同构，禁 orchestrator 侧工具名匹配（319-327 行
  既有纪律）
- D2 收割统一（场景 `首轮内部超时收割`/`后续轮 deadline 内部重装收割`/`通用错误臂收割`）：run_child 的内部超时（LoopError::TimedOut）与通用 `Err(error)` 臂均收割
  `child.last_events()`（attribute→renumber→live_send→extend；215 二次修订后计费不在收割链，见 `预算在文本投影单点计费`），不滤 Error 事件
  （失败原因须在 live 面可见；Error 对 subagent origin 本就落盘，event.rs persists_mid_turn
  既有臂）；收割后 finish_gated 聚合的 SubagentUsage rounds/tokens 真实化。可观测面=场景
  `首轮内部超时收割`、`后续轮 deadline 内部重装收割`、`通用错误臂收割`
- D2 deadline 内部重装：turn 2..N 不再用外部 `tokio::time::timeout` 包 run_turn，改为每轮
  前把绝对 deadline 余量经 `with_turn_timeout` 装进子循环（复用 turn.rs:323-330 既有机制），
  超时走子循环终局化段（TurnCompleted{failure} + Error 事件 + last_events 留存）；首轮仍由
  build_child_loop_with 武装边界值；绝对 deadline 一次性锚定，防 N×预算逃逸（188-F4 动机等价保留）
- D3 分账：`cap_events` 改两遍计费——先文本后载荷。文本面走新预算
  `SUBAGENT_TEXT_TOKEN_CAP = 8000`（常量预留 100 wrapper，实付 7900），覆盖实测 7270 token
  报告量级；载荷面（ToolResult::Inline / ToolCall arguments / Error）维持
  RESULT_TOKEN_CAP=1000 预算（常量与 WRAPPER_RESERVE_TOKENS 不改）。
  语义现行承载=场景 `文本优先——载荷击穿后报告存活` 的文本优先计费与场景
  `载荷面 1000 token 上限不放大` 的独立回落（两遍形态经 105/215 二次修订演进为文本投影）
- D3 截断标记（场景 `截断标记注入面同源`）：文本预算中途耗尽时在报告尾部追加
  `\n[subagent report truncated]`——215 二次修订后标记落首个截断轮的报告投影尾部
  （仅文本贡献进投影，与原「克隆最后文本事件」落点逐字节等价），报告与标记逐字节同源，
  不新增 wire 事件 kind。可观测面=场景 `截断标记注入面同源`
- D3 回落不动：纯 tool 轮独立预算回落（097/113）原样；`fit_tokens` 加权计费原样；
  `take()` 擦除原语语义原样（仅返回是否截断的布尔供标记用）
- 105 修订条（场景 `载荷面 1000 token 上限不放大`）：原冻结条款「cap_events 截断语义不得改」修订为「按载荷类分账的计费序」；
  「RESULT_TOKEN_CAP 常量不得改」保留（仍为载荷面上限）；105 两条禁止做原样保留。
  可观测面=场景 `载荷面 1000 token 上限不放大`
- 187 修订条：收割保证范围从「父中断 / EmptyResponse」扩展到「内部超时 / 通用错误 /
  deadline」；摘要落盘策略（persists_mid_turn）不动——失败现场以 live 面 + 真实化 usage 承载
- 215 修订条（场景 `记录面参数全量`/`记录面结果文本全量`）：计费点从发射锚（213 修订）迁至
  run_child 每轮的注入克隆；镜像/收割/子日志记录面收未裁剪事件，ToolCall `arguments` 不再为
  预算置 null、ToolResult 文本不再为预算清空；105 修订条与两禁止做原样保留。可观测面=场景
  `记录面参数全量`/`记录面结果文本全量`
- 215 二次修订条（场景 `预算在文本投影单点计费`）：注入克隆逐轮三趟计费中 payload/reasoning
  两趟在记录面全量解耦后零消费者、纯 tool 委派整轮 clone 为死功（评审确认）——`TailBudgets`
  瘦身为文本钱包+标记旗标，run_child 以零拷贝文本投影逐轮计费，payload/reasoning 面与
  `take_with_floor`/`ERROR_MESSAGE_FLOOR_TOKENS`/`SUBAGENT_REASONING_TOKEN_CAP` 退役；
  注入报告有界与标记逐字节同源不变、独立回落不变。可观测面=场景 `预算在文本投影单点计费`、
  `文本优先——载荷击穿后报告存活`、`字节单次计费回归`

## 边界

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败。 -->
<!-- tools/* 与 tooling/*：ToolDefinition 新字段 self_bounded 的机械初始化波及面（每站点补 false，TaskTool 补 true）+ orchestrator 豁免臂。 -->
<!-- agent/mod.rs：波及面仅限该文件内 ToolDefinition 字面构造（含测试夹具）的机械补字段。 -->
<!-- mcp/lua/lsp 三 adapter 与 run.rs：仅机械补 ToolDefinition 字段初始化。 -->
<!-- run.rs 另含 child_boundary_from 换源；sdk/harness.rs 同步换源。 -->

### Allowed Changes

- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-core/src/subagent/tests.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/tools/orchestrator.rs
- crates/shadow-core/src/tools/ask.rs
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/tooling/search_hint.rs
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-config/src/lib.rs
- crates/shadow-sdk/src/harness.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-mcp/src/tool.rs
- crates/shadow-lua/src/tool.rs
- crates/shadow-lsp/src/tool.rs
- specs/shadow-208-subagent-budget-harvest-result-fix.spec.md

### 禁止做

- 不允许「文本被预算抹掉」的轮走新预算回落（105 禁止做原样保留，208 不重开该口）
- 不允许同一轮事件面与注入面展示不同文本（截断标记必须随 cap 后事件流双面同源）
- 不改 `fit_tokens` 加权、不改 RESULT_TOKEN_CAP / WRAPPER_RESERVE_TOKENS 常量
- 不改纯 tool 轮独立预算回落（097/113 语义原样）
- 不改落盘策略（persists_mid_turn 摘要落盘原样；失败现场不新增落盘面）
- 不做 orchestrator 侧工具名匹配（豁免只认 definition 级旗标）
- 不改 wire schema（无新事件 kind、无版本 bump；标记走既有 TextDelta 文本面）
- 不改 provider 流空闲超时与每命令 exec 超时（逐步有界兜底原样）

## 排除范围

- 失败子代理工作事件落盘（187 落盘策略修订另立约）
- 子代理结果 spill 化路线（本合约走分账，不动 ToolResultRef 形态）
- SDK/CLI 之外入口的配置面扩展（serve/rpc 经 run.rs 共享 child_boundary_from，不单列）
- 并发闸容量与深度上限语义（188 原样）

## 完成条件

场景: task 工具免受 orchestrator 外层超时截杀
  测试:
    过滤: test_self_bounded_tool_skips_outer_timeout
    替身: stub_subagent_runner
    层级: 单元
  假设 TaskTool 定义 self_bounded=true 且 ctx.timeout 为 50ms
  当 task 调用的子代理 stub 运行 200ms 完成
  那么 结果 ok 且不产出 "tool timed out"

场景: 普通工具外层超时原样
  测试:
    过滤: test_ask_gated_call_is_exempt_from_per_call_timeout
    替身: stub_tool
    层级: 单元
  假设 非 self_bounded 工具在 ctx.timeout 内未完成
  当 orchestrator 外层超时触发
  那么 仍产出 "tool timed out"（既有行为回归，豁免不外溢）

场景: 子代理整轮预算默认无界
  测试:
    过滤: test_subagent_run_unbounded_by_default
    替身: scripted_provider
    层级: 单元
  假设 ChildBoundary 默认构造且 ctx.timeout 为 50ms
  当 子代理 scripted 运行约 200ms 正常完成
  那么 返回 ok 且不被 admission 派生预算在 50ms 附近切断

场景: 父键与子代理预算解绑
  测试:
    过滤: test_parent_turn_timeout_no_longer_bounds_children
    层级: unit
  假设 SessionLimits turn_timeout=Some 而新键缺省
  当 child_boundary_from 构造边界
  那么 ChildBoundary turn_timeout 为 None 且父循环仍持父键值

场景: 子代理上限新键接线
  测试:
    过滤: test_child_boundary_uses_subagent_timeout_key
    层级: unit
  假设 配置 [agent] subagent_turn_timeout_secs = 300
  当 四入口装配解析 SessionLimits 并构造边界
  那么 ChildBoundary turn_timeout 为 300s 且 SDK harness 同源

场景: 新键 0 值显式无界
  测试:
    过滤: test_subagent_turn_timeout_zero_is_unbounded
    层级: unit
  假设 配置 [agent] subagent_turn_timeout_secs = 0 或缺省
  当 resolver 解析
  那么 SessionLimits subagent_turn_timeout 为 None

场景: 排队限时独立快失败
  测试:
    过滤: test_queue_time_counts_toward_timeout
    层级: 单元
  假设 并发闸被占满且排队超过 admission 派生限时
  当 新 spawn 入队
  那么 快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（修订：原「排队计时入运行预算」语义废止）

场景: 首轮内部超时收割
  测试:
    过滤: test_internal_timeout_harvests_partial_events
    替身: scripted_provider
    层级: 单元
  假设 子代理边界 turn_timeout=200ms 且 scripted 子循环先产出工具事件与 TurnUsage 再超时
  当 run_child 返回 Err
  那么 events 含已产出的工作事件与 TurnUsage、usage 聚合 rounds 大于 0、Error 与 TurnCompleted{failure} 留存、stop(ok:false) 存在

场景: 后续轮 deadline 内部重装收割
  测试:
    过滤: test_later_turn_deadline_harvests
    替身: scripted_provider
    层级: 单元
  假设 max_turns=2 且绝对 deadline 在第二轮中途耗尽
  当 第二轮经子循环内部 turn_timeout 超时
  那么 超时走子循环终局化段（TurnCompleted{failure:interrupted} 落事件流）、第一轮事件保留、收割集 rounds 大于 0、无外部 future drop

场景: 通用错误臂收割
  测试:
    过滤: test_generic_error_harvests_partial_events
    层级: 单元
  假设 scripted provider 在产出工具事件后返回错误
  当 run_child 落入通用 Err 臂
  那么 已产出事件收割进 events 且 usage 聚合 rounds 大于 0、仍返回 Failed

场景: 187 中断收割回归
  测试:
    过滤: test_interrupt_harvests_partial_subagent_events
    层级: 单元
  假设 子代理运行中被父回合中断
  当 父循环收割
  那么 已产出子事件落盘且 SubagentStop{ok:false} 存在（原语义原样）

场景: 中断收割归因回归
  测试:
    过滤: test_interrupt_harvest_attribution_complete
    层级: 单元
  假设 收割尾部事件
  当 归因字段核对
  那么 每事件携带 origin 记录（原语义原样）

场景: 文本优先——载荷击穿后报告存活
  测试:
    过滤: test_text_survives_payload_exhaustion
    层级: 单元
  假设 事件流含超载荷面预算的大 ToolResult::Inline 与其后的报告 TextDelta
  当 文本投影计费执行（`cap_events` 两遍形态经 105/215 二次修订演进为零拷贝投影）
  那么 报告文本完整存活于最终文本、记录面保存全量载荷、二者互不挤占

场景: 放大后的报告预算容纳长报告
  测试:
    过滤: test_report_budget_enlarged_survives_long_report
    层级: 单元
  假设 子代理产出约 7000 token 的最终报告文本
  当 文本预算计费
  那么 报告全量存活且不含截断标记

场景: 截断标记注入面同源
  测试:
    过滤: test_truncation_marker_report_sourced_records_full
    层级: 单元
  假设 文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 注入投影计费与标记追加执行
  那么 注入报告以截断标记结尾且记录面事件流保存全量文本

场景: 载荷面 1000 token 上限不放大
  测试:
    过滤: test_payload_budget_still_caps_1000
    层级: 单元
  假设 无文本事件、仅大 ToolResult::Inline 载荷
  当 独立回落预算计费
  那么 记录面保存全量载荷文本且回落产物仍在 RESULT_TOKEN_CAP 预算内

场景: 纯 tool 轮回落回归
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  假设 子代理仅产出工具载荷无文本
  当 聚合回落执行
  那么 最终文本来自已计费事件聚合且独立预算（原语义原样）

场景: 字节单次计费回归
  测试:
    过滤: test_result_budget_charges_bytes_once
    层级: 单元
  假设 同一文本经报告投影计费
  当 预算核对
  那么 单次计费恰扣一次且报告完整保留原文本（原语义原样）

场景: 最终文本派生回归
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    层级: 单元
  假设 文本轮完成
  当 最终文本从文本投影派生
  那么 不重读 child.messages 且不二次计费（原语义原样）

场景: CJK 加权回归
  测试:
    过滤: test_cjk_result_budget_weighted
    层级: 单元
  假设 纯 CJK 文本结果
  当 fit_tokens 计费
  那么 按一字一 token 加权（原语义原样）

场景: 拉丁文本预算回归
  测试:
    过滤: test_latin_result_budget_unchanged
    层级: 单元
  假设 纯拉丁文本结果
  当 预算计费
  那么 计费权重与既有基线一致（原语义原样，文本面上限按 208 修订为准）

场景: 预算在文本投影单点计费
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 run_child 持有共享 TailBudgets（215 二次修订：零拷贝文本投影逐轮计费）
  当 扫描生产代码的计费调用面
  那么 投影计费点恰一处、零拷贝擦除原语定义恰一处且发射锚无计费（二次计费面结构性排除）
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景与 105/187/206 既有修复合约结构一致，无 Rule 提升面 -->
