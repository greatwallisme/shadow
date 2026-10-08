spec: task
name: "shadow-068-m1r7-core-efficiency"
inherits: project
tags: [m1, review-fix, efficiency, done]
depends: [shadow-020-cache-diagnostics, shadow-043-m1r4-tool-pipeline, shadow-005-cache-discipline]
estimate: 1d
---
## 意图

处置 M1 第七轮评审 4 项 shadow-core 效率存量（全部实证确认）。项目以「极速」与「>=99% 缓存命中」为核心目标，
这些重复 I/O 与冗余克隆位于热路径：(1) `spilled_bytes`（orchestrator.rs:316）对每个溢出结果文件整读回盘
计数——`materialize_result_limited` 在 spill 时已算过 `text.chars().count()` 却丢弃，`apply_aggregate_budget`
再写→读往返（多溢出结果 turn 每轮 MB 级同步阻塞 I/O 在异步执行器上）；(2) `build_request`（agent/mod.rs:769）
每 provider 阶段对整条会话 `to_vec()` 深克隆——`drive_turn` 至多 10 阶段/turn，大上下文每阶段整段 memcpy
（~5MB/turn 分配抖动）后再被 serde 二次序列化上线；(3) `run_turn`（agent/mod.rs:467）无条件
`last_events.clone_from(&events)`，但生产读者（run.rs:505 / interactive.rs:258）只在错误路径读；
(4) `CacheDiagnostics.records`（diagnostics/mod.rs:155）每 turn push 一条 `TurnUsage` 永不淘汰，与文档声明的
滚动窗口相悖（数万 turn 无界增长）。本合约全部为**纯效率重构**：对外可观测行为（请求 wire 字节、诊断数值语义、
错误路径事件）不变。

## 已定决策

- **spilled_bytes 消除**：`materialize_result_limited` 在 spill 时已计算字符数——把该计数随 outcome 携带
  （`ToolCallOutcome` 增内存态计数域，或 `ToolResultRef::Spilled` 扩展，命名按实现调整），`apply_aggregate_budget`
  直接读取计数，不再 `fs::read` spill 文件；spill 文件已被外部删除时计数仍有效（不退化）。计数只进内存不落 JSONL
- **build_request 增量**：按 turn 记忆化请求体——首阶段全量构建（含系统提示置顶），后续阶段仅增量追加
  `messages` 中自上一阶段新增的消息（工具回填/正文），与全量重建逐字节等价；消除每阶段 O(会话) 深克隆。
  缓存随 turn 重置，跨 turn 不共享
- last_events 错误路径专用：仅在 `result.is_err()` 时 `clone_from(&events)`（成功时保留上一次错误事件或清空），
  对齐文档「terminal error 后保留」语义；错误路径读者行为不变
- diagnostics 有界：`records` 改有界滚动环（保留最近 `CACHE_WINDOW_MAX` 条，实现建议 1000），
  `steady_state_hit_rate` / `detect_cache_break` 在窗口内计算逻辑与阈值不变，超界淘汰最旧

## 边界

### 允许修改
- crates/shadow-core/src/tools/orchestrator.rs（spilled_bytes / apply_aggregate_budget / 溢出计数携带）
- crates/shadow-core/src/tools/mod.rs（ToolCallOutcome / ToolResultRef 的计数域，仅内存）
- crates/shadow-core/src/agent/mod.rs（build_request 增量缓存、last_events 错误路径专用）
- crates/shadow-core/src/diagnostics/mod.rs（records 有界滚动环）

### 禁止做
- 不改变 `ToolResultRef::Spilled` 的序列化格式（`file://` 路径语义不变；计数只进内存不落 JSONL/事件）
- 不改变 last_events 在错误路径的语义（错误 turn 后 last_events 必须含该轮错误事件）
- 不改变 `steady_state_hit_rate` / `detect_cache_break` 的过滤条件（is_first/is_post_compact）与阈值常数
- 不改变请求 wire 字节（增量追加必须与全量重建逐字节一致，缓存前缀第一法则）
- 不改变 `materialize_result_limited` 的溢出边界与单结果/聚合预算常数（50K/200K/100K 契约不变）

## 完成条件

### Rule: spill-meter-no-disk-roundtrip — 聚合预算计量不读盘（类级）

本规则把「溢出结果的聚合预算计量不得整读 spill 文件」作为**一个类**约束：计数在 spill 时携带、计量时读取
内存计数；任何把 spill 文件读回计数的实现（含新增计量点）即违反，结构守卫与行为测试双绑定。

场景: 计量路径不调用整文件读取（critical，结构守卫）
  标签: critical
  测试:
    过滤: test_aggregate_budget_no_disk_read
    层级: 单元
  当 扫描 apply_aggregate_budget 及 spilled 计数读取路径
  那么 该路径不调用 `std::fs::read`（或等价整文件读取），计数来自 outcome 携带的内存值

场景: spill 文件删除后聚合预算仍正确计量（行为回归）
  标签: critical
  测试:
    过滤: test_spilled_bytes_counted_without_reading_file
    层级: 单元
  假设 工具产出超单结果上限的大文本并 spill；spill 后立即删除 spill 文件
  当 orchestrator.execute 后 apply_aggregate_budget
  那么 聚合预算仍按溢出文本字符数计量（后续结果按序降级），不因文件缺失而跳过计量

### Rule: spilled-count-carried — 溢出结果计数不再读盘

场景: spill 文件删除后聚合预算仍正确计量（critical）
  标签: critical
  测试:
    过滤: test_spilled_bytes_counted_without_reading_file
    层级: 单元
  假设 工具产出超单结果上限的大文本并 spill；spill 后立即删除 spill 文件
  当 orchestrator.execute 后 apply_aggregate_budget
  那么 聚合预算仍按溢出文本字符数计量（后续结果按序降级），不因文件缺失而跳过计量

场景: 携带计数与字符数一致
  测试:
    过滤: test_spilled_count_matches_char_count
    层级: 单元
  假设 工具产出含多字节字符（如中文/emoji）的超限文本并 spill
  当 execute 返回 outcome
  那么 携带的计数等于 `text.chars().count()`（字符数而非字节数）

### Rule: request-body-incremental — 请求体增量与全量一致

场景: 多阶段请求消息序列与全量重建逐字节一致（critical）
  标签: critical
  测试:
    过滤: test_request_body_matches_full_rebuild_across_phases
    层级: 单元
  假设 一个多阶段 turn（阶段间工具结果回填、正文追加）的 AgentLoop
  当 每阶段构建请求
  那么 每阶段请求 messages 与「从 store 全量重建」逐字节一致（系统提示置顶、工具消息顺序、正文顺序均相同）

场景: 请求体缓存跨 turn 不残留
  测试:
    过滤: test_request_body_cache_resets_per_turn
    层级: 单元
  假设 两个独立 turn 的 AgentLoop
  当 第二个 turn 的首阶段构建请求
  那么 请求含第二个 turn 的提示与历史，不含第一个 turn 遗留的尾部消息（增量缓存随 turn 重置）

### Rule: last-events-error-only — last_events 错误路径专用

场景: 成功 turn 不克隆 last_events
  测试:
    过滤: test_successful_turn_does_not_grow_last_events
    层级: 单元
  假设 一个已记录的失败 turn 后运行成功 turn
  当 成功 turn 完成
  那么 last_events() 不再含成功轮的事件（保持失败轮内容或清空，不随成功轮增长）

场景: 失败 turn 后 last_events 含错误事件（回归）
  标签: critical
  测试:
    过滤: test_failed_turn_last_events_contains_error
    层级: 单元
  假设 failing provider
  当 运行失败 turn
  那么 last_events() 含该轮的 `Error` 事件（错误路径读者行为不变）

### Rule: diagnostics-bounded — 诊断记录有界

场景: 记录数封顶
  测试:
    过滤: test_diagnostics_records_bounded
    层级: 单元
  假设 CacheDiagnostics 记录超过 CACHE_WINDOW_MAX 条
  当 持续 record
  那么 records().len() 不超过窗口上限，最旧记录被淘汰

场景: 窗口内稳态命中率与破坏检测仍正确
  测试:
    过滤: test_diagnostics_window_rate_and_break_correct
    层级: 单元
  假设 窗口内含稳态轮与一次命中率下降
  当 计算 steady_state_hit_rate 与 detect_cache_break
  那么 稳态命中率按窗口内非首轮/非压缩后轮计算，破坏检测在窗口内仍能定位并归因

## 排除范围

- spill 目录生命周期与清理（合约 043/052 覆盖）
- 请求 wire 序列化的 provider 侧实现（合约 021/028/039 覆盖）
- 缓存命中率 CI 门禁阈值（合约 020 覆盖，本合约不改阈值）
- TUI / CLI 侧效率（合约 070/071 覆盖）
