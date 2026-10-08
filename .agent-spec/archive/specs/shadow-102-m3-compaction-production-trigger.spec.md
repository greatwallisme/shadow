spec: task
name: "shadow-102-m3-compaction-production-trigger"
inherits: project
tags: [m3, review-fix, core, cli, compaction, class-level, wiring, done]
depends: [shadow-101-m3-subagent-production-wiring]
estimate: 2d
---

## 意图

处置 M3 六轮评审确认的**压缩触发接线断层**类级缺陷：`micro_compact` 与自动压缩
阈值（`should_compact`/`over_threshold`）**全无生产调用方**。

事实链：`Compactor::micro_compact`（compaction/mod.rs:273-288）只被测试调用；
`Compactor::should_compact`（259-261）→ `ContextBudget::over_threshold` 无任何
生产消费者。CLI 只走显式 `/compact`（interactive.rs:183 → `compact_session`）。
因此契约 027 宣称的两项能力实际从不触发：
- **时间基微压缩**：`micro_compact` 的 `time_based_applies`（空闲 > `TIME_BASED_IDLE`
  = 30min 后丢弃陈旧轮尾）永不运行；
- **自动压缩阈值**：`should_compact` 的 `AUTOCOMPACT_GUARD`（=95k/128k 窗）只用于
  测试，真实上下文触顶前无自动压缩。

`TIME_BASED_IDLE`、`autocompact_threshold` 全部架空。本合约把「micro-compact 与
自动压缩在生产轮次驱动」固化为类级不变量。

## 已定决策

- **自动压缩驱动点**：`run_turn` 起始（`run_provider_phase` 之
  `build_request` 之前）计算当前 `estimate_tokens_messages(self.messages.get())`，
  若 `compactor.should_compact(used_tokens)`（或驱动的 `Compactor` 的
  `over_threshold`），则先跑一次 `compact()`（session-memory-first 全 fallback），
  **用压缩结果替换 `messages` 并标记 post-compact**（复用 `compact_session` 已建立
  的替换/re-weight 语义），再继续本轮 provider 请求。
  - 该自动压缩是「一次事」：压缩后 `messages` 大幅变小，`should_compact` 不再成立
    （除非摘要仍超阈值，此时不重复压同一轮——单轮一次自动压缩上限）。
  - 复用一个 `Compactor` 实例（`default_truncating` 生产路径）与既有
    `compaction_events`/`end_session_compact` 语义，不重建第二套压缩管线。
- **时间基微压缩驱动点**：`run_turn` 起始先调 `micro_compact(messages,
  last_assistant_at)`；若返回值 `Some(outcome)`（时间基触发），以其 `messages`
  替换会话并标记 post-compact，再进入自动压缩/正式 provider 阶段。微压缩先行、
  短路自动压缩（与 `micro_compact` 内部「time-based first」一致）。
  - `last_assistant_at` 取自会话最后一条 assistant 消息的时间戳（无则 None → 不
    触发）。
- **两者顺序固定**：微压缩（时间基、低成本）→ 自动压缩（阈值）→ provider 请求。
  - 复用 `Compactor` 上的同一把 mutex：两触发都经 `compact()`/`micro_compact()`
    的 `try_lock`，并发/重入时任一返回 Busy 则跳过该触发（不阻塞、不崩轮）。
  - `auto-compact` 具体生命周期事件（`EventKind::Compaction`）在触发时经
    `compaction_events` 产生并进入事件流。
    （钉定场景：`test_auto_compaction_fires_in_turn`）
- **CLI 接线**：CLI `build_agent` 把 `Compactor`（default_truncating）`Arc` 注入
  AgentLoop（新增字段或经方法装配）；交互/run/rpc 三模式经同一装配点，避免三处
  零散接线。`Compactor` 与 subagent 的 TaskRunner 装配同点（101），一次接线两能力。
  [2026-09-29 修订] 注入的生成器随 027 修订（2026-09-29 生产接线补全）升级为
  `LlmSummaryGenerator`——本条与「复用一个 Compactor 实例（default_truncating
  生产路径）」中的 default_truncating 措辞废止；装配单源
  `wire_runtime_capabilities_tuned` 与子代理 child 装配同步换装，驱动点/顺序/
  单轮上限/尽力而为语义零变化。
- **单源**：复用 `compaction::estimate_tokens_messages` 计量；`TIME_BASED_IDLE`、
  `AUTOCOMPACT_GUARD` 常量不变；不复刻压缩管线。
- 零回归纪律：027/066 既有场景原样通过——`test_auto_compaction_trigger`、
  `test_time_based_micro_compaction`、`test_micro_compaction_never_orphans_tool_results`、
  `test_micro_compaction_keeps_trailing_tool_run`、`test_session_memory_first`、
  `test_concurrent_compaction_rejected`、`test_compaction_failure_fallback`。
  生产触发为新增场景。
<!-- lint-ack: decision-coverage — 零回归条引用的测试多属 027/066 合约场景面（本合约本地钉定为「027 既有压缩场景零回归」），由各合约 lifecycle 守护 -->
<!-- lint-ack: external-io-error-strength — 空闲超时经注入时钟与假 provider 钉定时间基触发 seam，非真实网络 I/O 承诺 -->

## 边界

<!-- lint-ack: decision-coverage — 自动压缩驱动决策由 auto-compaction-trigger 规则
场景覆盖；时间基微压缩驱动决策由 micro-compaction-trigger 规则场景覆盖；顺序/复
用决策由 ordering-and-reuse 场景覆盖；零回归由各场景覆盖；决策关键词为技术中文
表述未被 matcher 识别 -->

### 允许修改
- crates/shadow-core/src/agent/mod.rs（run_turn 起始驱动 micro_compact + 自动压缩，
  经注入的 Compactor）
- crates/shadow-core/src/compaction/mod.rs（若需暴露 last_assistant_at 提取辅助或
  驱动方法，仅当实现需要）
- crates/shadow-cli/src/interactive.rs、run.rs、rpc.rs（build_agent 装配 Compactor
  到 AgentLoop）
- crates/shadow-core/src/agent/mod.rs 测试 / 新集成测试（生产触发守卫）

### 禁止做
- 不允许 `micro_compact` / `should_compact` 仍只有测试调用方（生产不驱动即半完成
  形态）
- 不允许自动压缩与微压缩在没有 Compactor 实例时依赖测试注入（生产装配必须经
  CLI build_agent 单点）
- 不允许在 `run_turn` 之外另建第二套压缩驱动（本合约只规定 run_turn 起始的驱动
  点，不开第二处）
- 不允许降低/改 `TIME_BASED_IDLE`、`AUTOCOMPACT_GUARD`、`SUMMARY_CAP_TOKENS`
  阈值语义（098 已定 cap；本合约只补驱动）
- 不允许压缩失败（Busy / SummaryFailed）中止整轮——压缩为尽力而为，失败则跳过
  触发、继续正式 provider 请求
- 不新增依赖

## 完成条件

### Rule: auto-compaction-trigger — 自动压缩在生产轮次触发

场景: 超阈值上下文自动压缩（critical）
  标签: critical
  测试:
    过滤: test_auto_compaction_fires_in_turn
    层级: 集成
  假设 一个估算 token 超 autocompact_threshold 的会话与注入的 default Compactor
  当 run_turn 起始驱动
  那么 先跑一次 compact()，messages 被压缩摘要替换
  并且 产生 Compaction 事件与 post-compact 标记（下一轮排除出稳态窗）

场景: 单轮一次压缩上限
  测试:
    过滤: test_auto_compaction_once_per_turn
    层级: 单元
  假设 超阈值且压缩后摘要仍高于阈值
  当 同轮自动压缩
  那么 仅压缩一次（不重复压同轮，避免无界循环）

场景: 压缩失败尽力而为不中止轮
  测试:
    过滤: test_auto_compaction_busy_skips_not_aborts
    层级: 单元
  当 Compactor mutex 忙（Busy）或摘要生成失败
  那么 跳过自动压缩，正式 provider 请求继续（不中止整轮）

### Rule: micro-compaction-trigger — 时间基微压缩在生产触发

场景: 空闲超时微压缩触发（critical）
  标签: critical
  测试:
    过滤: test_micro_compaction_fires_in_turn
    层级: 集成
  假设 最后 assistant 消息在 TIME_BASED_IDLE 之前且注入的 Compactor
  当 run_turn 起始驱动
  那么 先跑 micro_compact 用其 messages 替换会话并标记 post-compact
  并且 丢弃陈旧轮尾、保留最新交换（027 语义）

场景: 微压缩短路自动压缩
  测试:
    过滤: test_micro_compaction_short_circuits_auto
    层级: 单元
  当 微压缩已触发（返回 Some）
  那么 同轮不再跑自动压缩（顺序：微压缩先行并短路）

场景: 微压缩孤儿工具结果守卫
  测试:
    过滤: test_micro_compaction_never_orphans_tool_results
    层级: 集成
  当 时间基微压缩在工具交换边界触发
  那么 不产生孤儿 tool_result（027 既有守卫在生产驱动下同样成立）

### Rule: ordering-and-reuse — 驱动顺序与装配单点

场景: 装配经 CLI 共享单点
  测试:
    过滤: test_build_agent_wires_compactor
    层级: 单元
  当 审查 CLI build_agent
  那么 三模式经同一装配点把 Compactor 注入 AgentLoop（与 subagent 装配同点，
    不存在第三处零散注入）

场景: 027 既有压缩场景零回归
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  当 027 既有压缩/微压缩场景执行
  那么 原语义原样通过（驱动为新层，不改变压缩算术语义）
