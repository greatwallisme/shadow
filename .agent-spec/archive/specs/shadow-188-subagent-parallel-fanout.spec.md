spec: task
name: "shadow-188-subagent-parallel-fanout"
inherits: project
tags: [m5, subagent, parallel, performance, concurrency, done]
depends: [shadow-187-subagent-attribution-observability, shadow-143-m4-turn-boundary-no-hard-ceiling]
estimate: 2d
satisfies: [REQ-SHADOW-015]
---
## 意图

推翻合约 026「并行扇出不进 v1」的既有边界（用户 2026-09-07 定夺）：`task` 工具从串行独占升级为信号量有界并行扇出。父批内多个 task 调用进入既有编排分段并行执行，子代理层独立并发闸（默认 4）防失控；父上下文零子噪声——结果仍按调用序回填，父侧 KV 前缀不受子代理完成先后扰动。187 的字段级归因是本合约的前置：并行交错流中无 origin 字段则归因立即失效。

## 已定决策

<!-- lint-ack: flag-combination-coverage — 本合约非 CLI/MCP 表面，无输出旗标；启发式命中的 call_id/ID 为事件字段名非命令行旗标，组合覆盖由 order-backfill 场景族（声明序×完成序×回填序三组合）实质承担 -->


- 合约 026 边界「不实现 v1 并行子代理扇出」由用户 2026-09-07 推翻；本合约不修改 026 文件本体，以本合约为准（fanout 并行路径由 `test_fanout_four_concurrent` 验证存在、`test_no_parallel_fanout` 的 026 原断言由本合约场景族取代）
- `TaskTool` 注册改 `is_concurrency_safe=true`（进入编排器并行分段，由 `test_task_no_longer_barriers_batch` 验证）；子循环内部工具调用仍由子编排器自串行/自分段（每子独立 registry，子层语义不变）
- 子代理层并发闸：`SUBAGENT_LIMIT` 信号量默认 4（对齐 pi MAX_CONCURRENCY=4 与 186 MCP 限流档）；与编排器 `PARALLEL_LIMIT=8` 两层独立——8 是工具层、4 是子代理层（闸值生效由 `test_concurrency_from_config` 验证）
- 配置键：`shadow.toml` `[agents] subagent_concurrency`（默认 4）与 `max_depth`（默认 1；[2026-09-25 D9 定夺] 孙代理退役为默认不可达，机制与键保留可复活——187 depth-guard 修订，原「默认 2」随 2026-09-26 评审归真）；经 6 层合并与既有 trust 门控
- 超额排队：第 5 个并发 spawn 等待信号量而非报错；排队限时独立于运行预算（[2026-09-27 评审修订 S-8] 原「排队时间计入该委托的 turn_timeout 预算」语义已由 208 反向修订废止——准入限时（admission 派生）只管排队段、运行预算只来自 `ChildBoundary.turn_timeout`，排队耗时不再扣减运行预算；原句括注「186 排队计入预算的同型决策」一并废止：186 的排队预算是 MCP 握手 `connect_timeout` 连接预算，与子代理 turn 预算不同域不构成同型；现行语义由 `test_queue_time_counts_toward_timeout` 验证，[2026-09-27 复审 F-10] 有限 turn_timeout 下「排队后入场者按完整预算完成」另由 `test_queued_child_keeps_full_run_budget` 钉定）
- 结果回填序 = `original_order`（父对话顺序确定，与子完成先后解耦；`test_backfill_follows_original_order` 验证慢任务先声明时回填仍按调用序——[2026-09-27 评审修订 S-4] 测试重写为真父批装配：单批两 task 慢者先声明，断言父对话中两条 tool_result 的顺序等于声明序、call_id 对应正确、且慢者确实后完成（完成先后由 stop 时序证））
- live 通道每子独立 mpsc；父循环 select 多路转发（seq 仍由父发射点统一分配；seq 全局序由 187 `test_drained_subagent_events_seq_contiguous` 承接验证[2026-09-27 复审 F-9 归真：原引 `test_live_events_seq_contiguous` 全仓无此测试名，真名为 038/187 同引的 `test_drained_subagent_events_seq_contiguous`]）
- 父上下文纪律不变量：子代理任何事件（含 live 转发面）不进入父 LLM 上下文；父只收 1000-token 帽内最终结果
- 兄弟隔离：单子失败/panic 只折叠该子结果（错误文本进该子 Done 行），兄弟继续运行（`test_sibling_failure_isolated` / `test_sibling_panic_isolated` 验证；[2026-09-27 复审 F-5] panic 臂的收容点上移到委托边界——子 future panic 经 run_gated 捕获转为 Failed 结果并补齐 error+usage+stop(ok:false) 记录，不再留 start-without-stop 洞，真实 panic 载荷（F-1）随结果文本可观测，记录面由 `test_sibling_panic_isolated` 记录断言钉定）
- 取消传播：父回合中断 → JoinSet abort 全部运行中子任务；被 abort 子产生 `SubagentStop{ok:false}` + Failed("cancelled")

## 边界

### 允许修改
- crates/shadow-core/src/subagent/**
- crates/shadow-core/src/tooling/mod.rs（TaskTool 并发标记与 definition）
- crates/shadow-core/src/tools/orchestrator.rs（两层闸协调注释/单点调整）
- crates/shadow-config/src/**（新配置键）
- crates/shadow-cli/src/**（接线新配置）
- crates/shadow-sdk/src/**（接线新配置）

### 禁止做
- 不修改 shadow-protocol 事件词汇表（187 已定案，wire 不再动）
- 不绕过 PARALLEL_LIMIT / SUBAGENT_LIMIT 任一层闸
- 不改变结果回填的 original_order 语义
- 不把排队中的 spawn 静默丢弃（必须等待或显式失败）
- 不在子代理层引入工作窃取/优先级调度（v1 先到先服务）
- 不破坏 043 同批读写序（task 在并行分段中的位置语义不变）

## 完成条件

### Rule: bounded-fanout — 有界扇出

场景: 默认并发 4 内全并行（critical）
  标签: critical
  测试:
    过滤: test_fanout_four_concurrent
    层级: 单元
  假设 父单批发出 4 个 task 调用且子任务各耗时 ~200ms
  当 编排器执行该批
  那么 总耗时接近单子耗时（并行成立）而非四倍串行

场景: 第 5 路排队等待
  测试:
    过滤: test_fanout_fifth_queues
    层级: 单元
  假设 5 个 task 调用且 SUBAGENT_LIMIT=4
  当 执行
  那么 第 5 个等待至有空位后启动且最终全部完成

场景: 排队限时独立运行预算不扣减（[2026-09-27 评审修订 S-8] 原「排队时间计入超时预算」废止，语义由 208 接替）
  测试:
    过滤: test_queue_time_counts_toward_timeout
    层级: 集成
  假设 并发闸被占满且排队超过 admission 派生限时
  当 新 spawn 入队等待
  那么 委托快失败带 stop(ok:false) 记录且运行预算不被排队耗时扣减（208 语义回归）

场景: 排队后入场的子代理按完整运行预算完成（[2026-09-27 复审 F-10 新增] 有限 turn_timeout 臂——上一场景 turn_timeout=None 下「不扣减」一腿不可判，本臂钉运行钟面锚定在 admission 而非委托起点）
  测试:
    过滤: test_queued_child_keeps_full_run_budget
    层级: 集成
  假设 SUBAGENT_LIMIT=1 且前序子代理占用许可 800ms，排队子代理 turn_timeout=900ms、运行 500ms（排队+运行>预算>运行）
  当 排队子代理获得许可后运行
  那么 它按完整 900ms 运行预算完成而非被扣减后中途超时（若钟面自委托起点起算则 100ms 即超时，测试转红）

场景: 并发值可配置
  测试:
    过滤: test_concurrency_from_config
    层级: 单元
  假设 shadow.toml 设 `subagent_concurrency = 2`
  当 3 个 task 调用
  那么 第 3 个排队（信号量许可数=2 生效）

### Rule: order-backfill — 结果回填序

场景: 完成先后不扰动回填序（critical）
  标签: critical
  测试:
    过滤: test_backfill_follows_original_order
    层级: 集成
  假设 批内 task_A（慢，后完成）在 task_B（快，先完成）之前声明
  当 全部完成后父对话组装
  那么 A 的结果位于 B 之前（调用序=original_order）且工具结果 call_id 对应正确

场景: 快慢完成次序反转仍按声明序落盘
  测试:
    过滤: test_event_log_follows_declaration_order
    层级: 集成
  假设 批内 4 个 task 完成次序与声明次序相反
  当 检查父会话 JSONL 的 SubagentStop 顺序
  那么 各子事件流（按 origin 分组）内部时间线完整，父流 stop 顺序反映完成序且不影响回填序

场景: 父上下文零子噪声
  测试:
    过滤: test_parent_context_free_of_subagent_noise
    层级: 单元
  假设 扇出期间子代理产生大量事件
  当 父回合构建下一次 LLM 请求
  那么 请求上下文仅含各子 1000-token 帽内最终结果，无任何子 delta/进度文本

场景: 父侧缓存命中率不受扇出扰动
  测试:
    过滤: test_parent_cache_stable_under_fanout
    层级: 单元
  假设 稳态会话开启扇出回合
  当 扇出回合前后对比 prompt cache 命中
  那么 命中率维持 ≥99% 既有硬指标（前缀稳定第一法则）

### Rule: sibling-isolation — 兄弟隔离

场景: 单子失败兄弟继续
  测试:
    过滤: test_sibling_failure_isolated
    层级: 单元
  假设 3 个并行子代理中第 2 个 provider 报错
  当 该子失败
  那么 第 1/3 个正常完成且父收到各自的成败结果

场景: 单子 panic 不炸批
  测试:
    过滤: test_sibling_panic_isolated
    层级: 集成
  假设 3 个并行子代理中 1 个 panic
  当 父回收
  那么 其余完成且 panic 子结果为 Failed 文本（187 隔离语义在并行下成立）

场景: 单子失败文本进该子 Done 行且不污染兄弟
  测试:
    过滤: test_failed_child_error_text_scoped
    层级: 集成
  假设 3 个并行子代理中 1 个失败且错误文本含独特标记
  当 父对话组装完成
  那么 该标记只出现在失败子自己的 1000-token 结果里，兄弟结果与父其余上下文不含该标记

### Rule: cancel-propagation — 取消传播

场景: 父中断 abort 全部子任务
  测试:
    过滤: test_parent_interrupt_aborts_all_children
    层级: 单元
  假设 4 个子代理运行中父回合被中断
  当 取消传播
  那么 4 个子任务全部终止且各产生 SubagentStop{ok:false}

场景: 中断收割交错流归因完整
  测试:
    过滤: test_interrupt_harvest_attribution_complete
    层级: 单元
  假设 4 路扇出运行中被中断
  当 兜底收割已产出事件
  那么 每路已产出事件 origin 归因完整且互不串线（187 归因在并行下验收）

### Rule: two-layer-gates — 两层闸协调

场景: 工具层闸仍独立生效
  测试:
    过滤: test_orchestrator_parallel_limit_unchanged
    层级: 单元
  假设 批内混有 8 个并发安全工具调用（含 2 个 task）
  当 编排器分段
  那么 工具层 PARALLEL_LIMIT=8 语义不变且 task 不再构成 barrier

场景: task 不再阻塞同批后续调用
  测试:
    过滤: test_task_no_longer_barriers_batch
    层级: 集成
  假设 TaskTool 的 is_concurrency_safe 为 true 且批内 task 后跟一个并发安全工具调用
  当 编排器分段执行
  那么 后者在 task 仍 park 期间已完成（同段并行成立的直接观测；043 序对读工具仍成立：后置读不跨 barrier 见既有测试）

场景: fanout 并行路径取代 026 串行断言
  测试:
    过滤: test_fanout_four_concurrent
    层级: 集成
  假设 合约 026 的 fanout 排除已被本合约推翻
  当 跑 test_fanout_four_concurrent 与 026 原 test_no_parallel_fanout 对照
  那么 本合约 fanout 并行路径成立且 026 断言由本合约场景族取代

## 排除范围

- 子代理间直接通信 / inter-agent 邮件
- 跨 spawn 子代理 resume / pool
- 工作窃取 / 优先级调度
- 子代理层独立 JSONL（187 单文件归因已覆盖）
- fanout 语义下的自动预算联动（token 指数风险本轮靠深度守卫 2 + 结果帽约束，专项预算器留后续合约）
