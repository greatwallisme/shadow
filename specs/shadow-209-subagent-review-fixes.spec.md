spec: task
name: "子代理评审修复轮：队列预算下溢有界、注释单源、截断标记唯一、错误消息保底、reasoning 面封顶"
inherits: project
tags: [subagent, timeout, result-budget, observability]
depends: [shadow-208-subagent-budget-harvest-result-fix, shadow-187-subagent-attribution-observability, shadow-105-m3-subagent-result-budget-fallback-discriminator]
estimate: 0.5d
---

## 意图

修复 253a7b5（208 实现提交）代码评审确认的 5 findings。F1：`admission_from_context` 的
`checked_sub` 下溢（ctx timeout ≤ QUEUE_ADMISSION_GRACE）返回 None 使并发闸排队等待完全
无界——188-F2/F3 要防的形态倒置，且证伪其自身 doc「None 仅当 embedder 剥掉默认」（
`ToolContext.timeout` 是非 Option 的 Duration，不存在无超时上下文）。F2：四处陈旧权威
注释仍陈述 208 之前的 queue-adjusted 边界语义，与紧邻实现互相矛盾。F3：截断标记逐 slice
追加无去重，多轮长报告委派在注入面产生两个标记。F4：收割尾的分类 Error 事件 message 被
载荷预算清空，失败原因从记录面丢失。F5：ReasoningDelta/ReasoningText 绕过全部预算无上限
进入父可见事件面（`streamed_text_mut` 只盖 TextDelta/AssistantText），契约面「预算约束
父可读面」与实现存在偏差。

## 已定决策

- F1 队列预算恒有界（场景 `队列预算在下溢时仍有界`）：`admission_from_context` 改返回
  `Duration`（恒正）——`ctx.timeout.checked_sub(QUEUE_ADMISSION_GRACE)` 下溢时钳到
  `MIN_QUEUE_BUDGET`（1ms）而非 None；run_at_depth 的死 `None` 臂（无界排队分支）随之
  删除，排队等待在一切配置下有界。可观测面=场景 `队列预算在下溢时仍有界`、回归场景
  `排队限时独立快失败`、`子代理整轮预算默认无界`
- F1 注释单源（随 F1/F3 同 hunk 落地，由上列场景承载）：F2 的四处陈旧注释——run_at_depth
  门禁注释（原 595-597 行）、`admission_from_context` doc（原 666-672 行）、`run_child`
  doc（原 972-975 行）、`#[expect]` reason（原 982 行）——同步重写为与实现一致的单一语义源，
  不再出现「queue-adjusted」「排队计入边界预算」等已废止措辞
- F3 标记唯一（场景 `截断标记每次委派至多一次`）：`TailBudgets` 持标记已置位旗标，
  `TEXT_TRUNCATION_MARKER` 每次委派至多追加一次——置于首个截断点的最后文本事件；后续轮
  被丢弃的文本静默截断不再重复标记（截断事实已由首标记承载）。场景 `事件面文本预算截断`
  按此修订（原「后续 delta 仅标记」钉死双标记语义，废止）
- F4 错误消息保底（场景 `错误消息在载荷预算耗尽后保底`）：新增
  `ERROR_MESSAGE_FLOOR_TOKENS = 100` 与 `take_with_floor`——载荷预算可付时按剩余截断
  （原语义原样），付不起时错误消息保底 floor token 不清空；`EventKind::Error` 的计费臂
  换用之。失败原因在 live 面与记录面不再被前轮载荷击穿抹除。可观测面=场景
  `错误消息在载荷预算耗尽后保底`、回归场景 `错误与工具参数共享受载荷预算`
- F5 reasoning 封顶（场景 `reasoning 流按独立预算封顶`）：`shadow-protocol` 的
  `EventKind` 新增 `streamed_reasoning_mut`（与 `streamed_text_mut` 同构，盖
  ReasoningDelta/ReasoningText 双形态）；`TailBudgets` 新增第三独立预算
  `SUBAGENT_REASONING_TOKEN_CAP = 2000`（报告 8000 > reasoning 2000 > 载荷 1000），
  `cap` 增第三遍计费。reasoning 是 observability 面不注入父对话，截断不加标记。可观测面=
  场景 `reasoning 流按独立预算封顶`、`reasoning 封顶不侵占报告与载荷预算`
- 常量与计费原语不动：`RESULT_TOKEN_CAP`/`WRAPPER_RESERVE_TOKENS`/
  `SUBAGENT_TEXT_TOKEN_CAP` 值原样；`fit_tokens` 加权原样；文本/载荷两遍计费序原样
  （208 D3 分账不重开）

## 边界

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败。 -->
<!-- subagent/mod.rs：admission_from_context 签名与门禁 match 简化、TailBudgets 第三预算与标记旗标、take_with_floor、四处注释重写。 -->
<!-- subagent/tests.rs：新增 4 选择器 + test_event_text_capped_to_result_budget 按标记唯一语义修订。 -->
<!-- protocol/event.rs：仅新增 streamed_reasoning_mut 访问器，与 streamed_text_mut 同构。 -->
<!-- doc/dev-plan.md：仅追加 209 记录行。 -->

### Allowed Changes

- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-core/src/subagent/tests.rs
- crates/shadow-protocol/src/event.rs
- specs/shadow-209-subagent-review-fixes.spec.md
- doc/dev-plan.md

### 禁止做

- 不允许排队等待在任何配置下无界（下溢必须钳到正预算，禁止回退 None 分支）
- 不允许同一委派的注入面出现两个截断标记（105 双面同源条款原样适用唯一标记）
- 不改 `fit_tokens` 加权、不改 RESULT_TOKEN_CAP / WRAPPER_RESERVE_TOKENS /
  SUBAGENT_TEXT_TOKEN_CAP 常量值
- 不改文本/载荷两遍计费序与纯 tool 轮独立回落（097/113、208 D3 语义原样）
- 不改 wire schema（reasoning 截断走既有事件文本面，无新事件 kind、无版本 bump）
- 不改并发闸容量、深度上限、落盘策略、orchestrator 豁免臂（188/208 原样）
- 不给 reasoning 面加注入面或落盘面（observability 截断不新增标记与事件）

## 排除范围

- 父循环自身的 reasoning 面预算（主循环转发面不属子代理收割面）
- reasoning 截断的可观测告警或事件（静默截断为本合约定案）
- 队列预算独立配置键（沿用 exec timeout 派生，188-F2 单旋钮决策不动）
- 收割尾 Error 事件的重复抑制（finish_gated 汇总 Error 与分类 Error 并存原样）

## 完成条件

场景: 队列预算在下溢时仍有界
  测试:
    过滤: test_queue_budget_bounded_under_admission_grace
    替身: scripted_provider
  假设 ctx timeout 为 500ms（低于 1s 准入宽限）且并发闸被前两名占满
  当 第三名 spawn 入队
  那么 在有界时间内快失败带 stop(ok:false) 记录且无 start 记录（不悬挂、不无界等待）

场景: 排队限时独立快失败
  测试: test_queue_time_counts_toward_timeout
  假设 并发闸被占满且排队超过 admission 派生限时
  当 新 spawn 入队
  那么 快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（208 语义回归）

场景: 子代理整轮预算默认无界
  测试:
    过滤: test_subagent_run_unbounded_by_default
    替身: scripted_provider
  假设 ChildBoundary 默认构造且 ctx.timeout 高于宽限
  当 子代理运行超过 admission 派生预算完成
  那么 返回 ok（208 语义回归，F1 不改运行预算面）

场景: 截断标记每次委派至多一次
  测试: test_text_truncation_marker_placed_once_per_delegation
  假设 首个 slice 文本超文本预算耗尽、后续 slice 再产文本
  当 两遍 cap 计费执行
  那么 标记仅在首个截断点出现一次、后续 slice 文本被清空且不含第二个标记

场景: 标记注入面同源
  测试: test_truncation_marker_report_sourced_records_full
  假设 文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 注入克隆计费与标记追加执行
  那么 注入报告携带同一标记字节且恰一次且记录面保存全量文本（208 语义回归 + 215 记录面全量 + F3 唯一性）

场景: 事件面文本预算截断
  测试: test_event_text_capped_to_result_budget
  假设 文本超预算耗尽后再入后续 delta
  当 cap 计费执行
  那么 首 slice 截断至预算加唯一标记、后续 delta 清空且无第二标记（按 F3 修订）

场景: 错误消息在载荷预算耗尽后保底
  测试: test_error_message_keeps_floor_under_exhausted_payload
  假设 前 slice 大 ToolResult 耗尽载荷预算、后 slice 含错误事件
  当 cap 计费执行
  那么 错误消息按 ERROR_MESSAGE_FLOOR_TOKENS 保底存活不清空

场景: 错误与工具参数共享受载荷预算
  测试: test_error_and_tool_args_share_payload_budget_not_text
  假设 载荷预算充足且事件流含大错误消息
  当 cap 计费执行
  那么 错误消息按载荷预算截断且不触碰文本预算（208 语义回归）

场景: reasoning 流按独立预算封顶
  测试: test_reasoning_stream_capped
  假设 事件流含超 SUBAGENT_REASONING_TOKEN_CAP 的 ReasoningDelta 累计
  当 cap 计费执行
  那么 reasoning 文本在 2000 token 预算内截断且不加截断标记

场景: reasoning 封顶不侵占报告与载荷预算
  测试: test_reasoning_budget_independent_of_text
  假设 reasoning 计费满额后同一事件流再入报告文本与工具载荷
  当 cap 计费执行
  那么 报告与载荷按各自预算原样计费互不挤占

场景: 文本优先——载荷击穿后报告存活
  测试: test_text_survives_payload_exhaustion
  假设 事件流含超载荷预算的大 ToolResult 与其后的报告 TextDelta
  当 两遍计费执行
  那么 报告完整存活、载荷被截、互不挤占（208 语义回归）

场景: 载荷面 1000 token 上限不放大
  测试: test_payload_budget_still_caps_1000
  假设 纯 tool 轮大载荷
  当 载荷预算计费
  那么 载荷在 RESULT_TOKEN_CAP 预算内截断（208 语义回归）

场景: 放大后的报告预算容纳长报告
  测试: test_report_budget_enlarged_survives_long_report
  假设 约 7000 token 的最终报告
  当 文本预算计费
  那么 报告全量存活且不含标记（208 语义回归）

场景: 首轮内部超时收割
  测试:
    过滤: test_internal_timeout_harvests_partial_events
    替身: scripted_provider
  假设 子代理边界 turn_timeout 武装且子循环先产出事件再超时
  当 run_child 返回 Err
  那么 已产出事件收割、usage rounds 大于 0（208 语义回归，F4 保底适用于收割尾）

场景: 后续轮 deadline 内部重装收割
  测试:
    过滤: test_later_turn_deadline_harvests
    替身: scripted_provider
  假设 max_turns=2 且绝对 deadline 在第二轮中途耗尽
  当 第二轮经子循环内部超时
  那么 终局化段完整、第一轮事件保留、rounds 大于 0（208 语义回归）

场景: 通用错误臂收割
  测试: test_generic_error_harvests_partial_events
  假设 子代理产出事件后返回错误
  当 run_child 落入通用 Err 臂
  那么 事件收割进 events 且 rounds 大于 0、仍返回 Failed（208 语义回归）
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景，与 105/187/206/208 既有修复合约结构一致，无 Rule 提升面 -->
