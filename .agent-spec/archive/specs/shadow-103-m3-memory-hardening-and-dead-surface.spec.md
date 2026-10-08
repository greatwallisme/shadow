spec: task
name: "shadow-103-m3-memory-hardening-and-dead-surface"
inherits: project
tags: [m3, review-fix, memory, provider, class-level, cleanup, done]
depends: [shadow-102-m3-compaction-production-trigger]
estimate: 1d
---

## 意图

处置 M3 六轮评审确认的两族**护栏与死面**类级缺陷：

**(1) MemoryStore 条目名未清洗 → 路径穿越（F12）。**
`MemoryStore::append`（memory/lib.rs:206）
`std::fs::write(self.dir.join(format!("{}.md", entry.name)), ...)` 与
`DreamPass::run_phases`（398 行）同构写法，未对 `MemoryEntry.name` 做任何消毒。
若 name 含 `../`、`/`、空路径段，可越界写入 store 目录之外的路径。当前无生产写入
方（025 整体 library-only，见 F13-wiring 同族），一旦 `/memory` 命令或 auto-sink
接线即暴露。本合约在**源头**防住，即使未来接线也无穿越面。

**(2) anthropic 死常量与死 API（F14）。**
- `SUMMARY_TOKEN_CAP`（anthropic/mod.rs:33）声称「027 经共享 capability 常量消费」，
  实际 core 用自身 `compaction::SUMMARY_CAP_TOKENS = 20_000`——两个独立 20_000
  常量漂移，正是 093 要消除的模式。
- `is_warmed_up` / `warmup_status` / `latch_snapshot` 无任何生产消费者。
- `DEFAULT_MAX_TOKENS` 供 `build_body` 的 `max_tokens = None` 兜底，真实有用但无
  独立消费面（与 SUMMARY_TOKEN_CAP 语义分离已由 093 完成）。

本合约把「记忆条目名消毒防穿越 + anthropic 死面收敛（跨 crate 摘要 cap 单源 +
无消费 API 删除）」固化为类级不变量。

## 已定决策

- **name 消毒单源**：`MemoryStore` 写入路径统一经一个消毒函数
  `fn safe_topic_name(name: &str) -> Option<String>`：仅保留字母数字 + `-`/`_`；
  拒绝含路径分隔符（`/`、`\`）、`.` 段、`..`、空/空白、控制字符的名字
  （`None` → 该 append 返回错误或跳过，绝不静默改写导致内容落错文件）。append 与
  DreamPass::run_phases 共用同一消毒（两处同源，一处写错即漂移）。
  （钉定场景：`test_memory_name_rejects_path_traversal`、`test_memory_sanitize_single_source`、
  `test_memory_dream_phase_sanitizes_names_too`）
  - 消毒在**拼接路径前**做，杜绝 `dir.join()` 前有路径注入。
  - 名称冲突：消毒后同名（如 `a b` 与 `a_b`）由调用方负责，本合约只防路径穿越，
    不引入新去重。
<!-- lint-ack: decision-coverage — 显式不作为决策（不引入去重），无新增行为面可钉；穿越面由 test_memory_name_rejects_path_traversal 钉定 -->
- **跨 crate 摘要 cap 单源**：anthropic 的 `SUMMARY_TOKEN_CAP` 删除或改为引用
  shadow-core 的 `compaction::SUMMARY_CAP_TOKENS`（因依赖方向 provider 不反向依赖
  core，故**删除**该独立常量，核心摘要 cap 以 `compaction::SUMMARY_CAP_TOKENS`
  单源为准；anthropic 侧若确需 shared 常量，移到 `shadow-protocol`
  或 capability 由两侧共同引用，禁止两 crate 各持独立 20_000）。
  - 恢复 093 的「摘要预算与 session 输出上限语义分离」（2026-08-23 由 shadow-144 重构
    落地面）：摘要上限单源不变；session 输出上限改为「`max_output_tokens` config 覆盖 ??
    capability 默认」解析链（原独立兜底常量 `DEFAULT_MAX_TOKENS = 20_000` 删除），
    `SUMMARY_TOKEN_CAP` 的独立 20_000 不再存在于 anthropic。
- **死 API 收敛**：
  - `is_warmed_up` → 替换为 `warmup_status()`（已有生产面），删除无消费者的
    `is_warmed_up`。若 `warmup_status` 也无消费者但为公共可观测 API，保留（审计/
    调试可观测面）；仅删除**完全无消费者**的方法与内含的重复状态读取。
  - `latch_snapshot()` 若零消费者则删除（保留 `latch_config` 内部状态）。
    （钉定场景：`test_is_warmed_up_removed`、`test_warmup_status_observable`）
  - 逐项以 grep 确认零消费后删除；删除伴随守卫测试防回潮（同 093 的
    `test_collect_final_text_removed` 模式）。
- **零回归**：025/028 既有场景原样通过——`test_append_and_index`、
  `test_dream_consolidates`、`test_static_core_cache_control`、
  `test_warmup_status`/`test_warmup_config_consistency`（若断言 `is_warmed_up`，
  改为 `warmup_status` 语义）。死面删除后注释/文档同步（注释如实化）。
<!-- lint-ack: decision-coverage — 零回归条引用的测试多属 025/028 合约场景面（本合约本地钉定为「025/028 零回归」场景），由各合约 lifecycle 守护 -->
<!-- lint-ack: output-mode-coverage — 记忆 markdown 文件写入即本合约核心写路径，已由 append/消毒场景族钉定，模式枚举未识别中文场景措辞 -->

## 边界

<!-- lint-ack: decision-coverage — name 消毒决策由 topic-name-sanitize 规则场景覆盖；
cap 单源决策由 summary-cap-single-source 规则场景覆盖；死 API 收敛由
dead-surface 规则场景覆盖；零回归由各场景覆盖；决策关键词为技术中文表述未被
matcher 识别 -->

### 允许修改
- crates/shadow-memory/src/lib.rs（safe_topic_name 消毒 + append/run_phases 消费 +
  守卫测试）
- crates/shadow-memory/src/tests.rs（新消毒守卫）
- crates/shadow-provider/src/anthropic/mod.rs（删 SUMMARY_TOKEN_CAP / is_warmed_up
  / latch_snapshot 死面 + doc 同步）
- crates/shadow-provider/src/anthropic/tests.rs（断言修正 + 死亡词守卫）
- crates/shadow-core/src/compaction/mod.rs（若作为摘要 cap 唯一单源被引用，保持
  SUMMARY_CAP_TOKENS）

### 禁止做
- 不允许 `MemoryStore` 任何写路径在拼接路径前不对 name 消毒（append 与 run_phases
  必须同源消毒，只消毒一处即半完成形态）
- 不允许消毒函数静默改写名字到错误文件（非法名必须显式失败，不由 sanitize 改写到
  与原始意图不符的落点）
- 不允许 anthropic 保留独立 `SUMMARY_TOKEN_CAP` 值（与 core 的
  SUMMARY_CAP_TOKENS 双 20_000 即漂移，必须收敛为单源）
- 不允许删除仍有消费者的公共 API（逐项 grep 确认零消费后才删）
- 不允许在删除 `is_warmed_up`/`latch_snapshot` 时破坏 `latch_config`/`warmup_status`
  的内部状态语义
- 不改《session 输出上限与摘要上限语义分离》纪律（093 已分离、shadow-144 重构其落地面：
  解析链取代独立兜底常量，两语义仍不得共用同一来源）
- 不新增依赖

## 完成条件

### Rule: topic-name-sanitize — 记忆条目名防路径穿越

场景: name 含路径分隔符被拒（critical）
  标签: critical
  测试:
    过滤: test_memory_name_rejects_path_traversal
    层级: 单元
  假设 entry.name = "../evil" 或 "./x" 或含 "\\" 或含 "/" 或为 ".."
  当 append 该 entry
  那么 返回错误或跳过（绝不写入 store 目录之外）
  并且 store 目录内不出现穿越落点文件

场景: append 与 dream 两写路径同源消毒（critical）
  标签: critical
  测试:
    过滤: test_memory_dream_phase_sanitizes_names_too
    层级: 单元
  当 DreamPass::run_phases 处理含非法名的 entry
  那么 与 append 使用同一消毒函数（不在两处各写一套）
  并且 不越界写入

> **2026-09-02 修订注记（shadow-180）**：纯代码 DreamPass 退役后，本场景
> 不变量迁移到 LLM 反思 pass 的确定性 settle 后置步——LLM 产出经
> `safe_topic_name` 全量校验（同源消毒）后才落盘，非法名中止整个 settle
> 且零部分写。消毒单源与「不越界写入」承诺原样延续，载体随实现迁移。

场景: 合法 name 消毒透明
  测试:
    过滤: test_memory_legal_name_passthrough
    层级: 单元
  假设 name = "memory-project" 或 "shadow-m3-review"
  当 append 处理
  那么 name 未被误改，写入预期路径（消毒只防穿越，不改写合法名）

场景: 消毒函数单一来源守卫
  测试:
    过滤: test_memory_sanitize_single_source
    层级: 单元
  当 结构守卫扫描 memory 非测试源码
  那么 写路径中出现在路径拼接前的消毒逻辑仅一处（safe_topic_name），不存在第二处
    `dir.join(format!("{}.md", ...))` 直连 name

### Rule: summary-cap-single-source — anthropic 摘要 cap 单源收敛

场景: anthropic 无独立摘要 cap 常量（critical）
  标签: critical
  测试:
    过滤: test_no_anthropic_independent_summary_cap
    层级: 单元
  当 结构守卫扫描 anthropic 非测试源码
  那么 不存在独立 `SUMMARY_TOKEN_CAP` 20_000 常量（或不含独立 20_000 摘要 cap
    字面量）
  并且 摘要 cap 以 shadow-core `compaction::SUMMARY_CAP_TOKENS`（或经
    shadow-protocol 共享常量）为单源

场景: 输出上限与摘要上限分离保留
  测试:
    过滤: test_max_tokens_default_semantic_split
    层级: 单元
  当 028 既有 max_tokens 分离守卫场景执行（2026-08-23 由 shadow-144 重构落地面：
  解析链取代独立兜底常量，分离纪律不变）
  那么 session 输出上限不与摘要 cap 共享来源（无 unwrap_or(SUMMARY_*) 形态）

### Rule: dead-surface — 零消费者 API 删除且防回潮

场景: is_warmed_up 无消费者已删（critical）
  标签: critical
  测试:
    过滤: test_is_warmed_up_removed
    层级: 单元
  当 grep 确认 is_warmed_up / latch_snapshot 零生产消费者
  那么 两符号从 anthropic 源码删除
  并且 结构守卫断言两符号不回流（防回潮）

场景: warmup_status 可观测面保留
  测试:
    过滤: test_warmup_status_observable
    层级: 单元
  当 需要读取预热状态
  那么 warmup_status() 仍可用（公共可观测面，非死面）

场景: 025/028 零回归
  测试:
    过滤: test_append_and_index
    层级: 单元
  当 memory 与 anthropic 既有场景执行
  那么 原语义原样通过（断言引用 is_warmed_up 处改为 warmup_status 等价语义）
