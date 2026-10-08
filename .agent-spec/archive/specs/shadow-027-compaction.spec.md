spec: task
name: "shadow-027-compaction"
inherits: project
tags: [m3, compaction, cache, done]
depends: [shadow-005-cache-discipline, shadow-026-subagents]
estimate: 6d
satisfies: [REQ-SHADOW-008]
---
## 意图

实现缓存友好的上下文压缩：压缩是一等公民轮次，摘要由 LLM 一次性请求生成
（027 修订 2026-09-01：原「fork 子代理复用父前缀」决策修订为一次性
provider 请求 + 显式 `skip_cache_write`——shadow 的冻结 system 前缀由
`AgentLoop::build_request` 在请求组装时注入，直接基于 `Provider` trait 的
摘要请求无法复用前缀字节，故兑现该决策的反污染半边并如实记录取舍），
并实现 session-memory 优先与微压缩（时间基 / cache_edits / API 层）。

027 修订 2026-09-02（三家对照取证后，`doc/reference/compaction-mechanisms-comparison.md`）：
摘要请求消息形态任何路径不拍平；摘要 prompt 以 claude-code `getCompactPrompt`
全家族逐字采纳替换自造句；PTL 处置从保守折半升级为类型化精确丢头
（provider 层产出 `PromptTooLong { used, limit }`，压缩层按 gap 精确计算丢量）；
auto 压缩补连续失败熔断（CC 同参）——上述四项均为对照 CC/codex 逐字段
取证后的差异修复，非行为重设计。

## 已定决策

- 压缩是一等公民轮次：独立 `turn_id`，触发 `pre_compact` / `post_compact` hooks
- 摘要上限 `20k` tokens
- 预算：`effectiveWindow` = model.contextWindow - reservedForSummary(<=20k)；`autocompactThreshold` = effectiveWindow - 13k；输出预留 4k
- session-memory 优先：先基于磁盘 summary.md 压缩（保留 ≥10k tok / ≥5 条消息），不行再全量
- [027 修订 2026-09-01] 摘要生成 = 一次性 LLM 请求（`LlmSummaryGenerator`，直调
  `Provider::stream_chat`）：输入为 keep-eligible 会话 + 摘要指令；请求显式
  `skip_cache_write: true` 不留缓存尾（原「fork 子代理复用父前缀=缓存命中」
  决策在此修订，理由见意图段）；`TruncatingGenerator` 降为无 provider 场景回退
- [027 修订 2026-09-29] 生产接线补全（日落实现债）：上条承诺的唯一生产实现此前
  **零生产调用方**——五个生产构造点（auto 装配父/子两处、TUI `/compact` 臂、
  `/compact select`、`manual_compaction_round`）全部接截断生成器，属「承诺-实现
  半途」。取证三证在案：临时探针（TruncatingGenerator 实际触发）、本地 provider
  请求日志（/compact 时间窗零请求）、会话 JSONL 摘要为机械 `role: text` 拼接。
  本修订全点换装：经单源生产构造 `Compactor::with_provider` /
  `AgentLoop::production_compactor`，截断生成器退为测试替身与保留回退
  （不再出现在任何生产构造点）
- [027 修订 2026-09-29b] 自动轮活体反馈：阈值轮在 `run_turn` 内驱动，而 `compacting`
  状态词此前只由手动 `/compact` 臂直置——自动轮发生时 TUI 只有回合本身的 `run` 词，
  「正在压缩」与「正在等模型」不可区分。修订后 core 在阈值轮摘要请求期间置活体标志
  （`compaction_active_handle`，`Arc<AtomicBool>`，与 176 的 ctx/hit 快照同族——
  回合期 agent 被 future 独占，TUI ticker 靠预取句柄读原子），TUI turn ticker 与
  `refresh_stats` 两处同步进活动行状态词：自动轮期间显示 `compacting Ns`，轮后回
  `run Ns`，翻转当帧即重绘。micro 轮机械瞬时零模型请求，不置标志；手动面的直置
  语义不变（臂自持 spinner select 循环，主循环同步点不在场，无双真冲突）。
- 摘要请求反污染面：`ChatRequest.skip_cache_write`（serde skip-serializing，
  wire 零变化）→ anthropic 适配器据此不放消息级 marker（[027 修订 2026-09-11
  随 190] 根治原「移动 message marker 到倒数第二条」：one-shot 请求经
  `keep_eligible` 剔除 system 且 `tools: None`，前缀渲染序 tools→system→messages
  使其自 0 字节与主缓存条目发散，penultimate marker 从未读命中、纯付 1.25x 死写
  溢价；不放后 1x 全价不缓存，严格更省）
- [027 修订 2026-09-01] 摘要正文落盘：`Compaction` 事件增列
  `summary: Option<String>`（serde Option 缺省、旧文件零迁移；带 summary 的
  事件 `min_session_version = 7`，`CURRENT_SESSION_VERSION` 随之 bump）；
  resume 由 CLI `reconstruct_messages` 从事件重建压缩后上下文（修复原缺陷：
  resume 忽略 Compaction 事件、重放全部父链原始事件，压缩对重启后的会话无效）
- [027 修订 2026-09-01] `/compact [instructions]`：操作者焦点文本经
  `route_submit` → `compact_session(instructions)` → 摘要生成指令尾部的
  `Additional Instructions:` 块进入生成输入
- [027 修订 2026-09-02] 摘要请求消息形态：任何路径不拍平——请求 = keep-eligible
  会话按原 role 逐条保留 + 尾部摘要指令 user 消息；请求前预算预截断改为
  自最旧整条丢弃直至估算入预算（保新去旧、至少保留最新 1 条），废除
  拍平单条 user 的旧形态（CC/codex 两家参考实现任何路径均不拍平，取证对照 F1）
- [027 修订 2026-09-02 b5a00b6 评审] 预截断运行总账增量维护（b5a00b6 评审
  C6）：每丢一条仅按该条成本递减（逐条估算累加），禁止每丢一条对剩余全会话
  重跑整表估算——后者 O(n²) 字符扫描发生在压缩互斥锁持有的回合起点
- [027 修订 2026-09-02] 摘要 prompt：claude-code `getCompactPrompt` 全家族逐字
  采纳为 prompt/assets 资产 + `prompt/texts.rs` 单源常量（禁工具前言 +
  9 段 BASE_COMPACT_PROMPT + `Additional Instructions:` 中位插入 + 禁工具尾注）；
  自造三要点句废除。生成正文按 CC `formatCompactSummary` 同构后处理：
  剥 `<analysis>` 草稿块、`<summary>` 块改写为 `Summary:` 标题后才进入重建
- [027 修订 2026-09-02] PTL 精确处置（类型化）：`shadow-provider` 增
  `ProviderError::PromptTooLong { used, limit }` 变体（分类归约 004，本合约消费）；
  压缩层不再做错误字符串猜测。重试环：自最旧可摘要整条丢弃直至估算缩减
  ≥ `used - limit`（保尾方向），gap 解析失败回退自最旧丢 20%；
  上限 `MAX_SUMMARY_ATTEMPTS = 3` 不变，耗尽显式报错绝不静默（旧「折半」废除）
- [027 修订 2026-09-02] auto 压缩连续失败熔断：连续
  `MAX_AUTO_COMPACTION_FAILURES = 3` 次自动压缩失败后本会话停试 auto 触发
  （零 provider 调用）；manual `/compact` 不受限；任一轮成功重置计数。
  防 provider 持续故障时每回合一次废调用（CC
  MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES=3 同参）
- [027 修订 2026-09-02 b5a00b6 评审] 失败与停转全观测（b5a00b6 评审 C4）：
  每次推进熔断的失败（SummaryFailed / BaseOverBudget / SessionMemory）都发
  `compaction_failed` Error 事件（既有词汇，无协议扩展）；熔断达成后的首个
  过阈回合发一次性 `compaction_breaker_open` Error 事件告知操作者停转（此后
  熔断持有期静默防刷屏），成功轮清计数同时清 notice 旗标——未来再熔断再通知；
  跳过行为本身不变（回合正常继续，钉死场景不改动）
- [027 修订 2026-09-02 b5a00b6 评审] 摘要资格过滤单属主（b5a00b6 评审
  C8）：`compact()` 预过滤是唯一过滤点，摘要生成器依赖该前置条件不再对同一
  列表重复过滤（消除每轮一次全会话深拷贝与规则双属主漂移面）
- `/compact` 执行臂本地 spinner（无进度条——摘要是一次 LLM 请求无中间进度）：
  活动指示器点亮 `compacting {elapsed}`（2026-09-21 修订注：131 把指示器主显示面
  自 header 迁至输入栏上方活动行，compacting 文案随迁，点亮语义不变），完成后
  timeline 折叠只剩
  `Compacted X → Y tokens` 一条 notice（claude-code 对齐，用户已定夺）
- 压缩后缓存基线重置：`notifyCompaction` 等价物防误报破缓存
- 反污染：一次性内部请求显式禁用缓存写（`skip_cache_write`）
<!-- lint-ack: decision-coverage — skip_cache_write 的可观察行为由「摘要请求形态」「反污染」两场景双面钉死（请求显式携带该旗标且主缓存命名空间零污染），linter 未关联到反引号键属启发式失明 -->
<!-- lint-ack: observable-decision-coverage — 同上，反污染行为已被两场景断言覆盖 -->
- 压缩后文件状态保留：保留已读 / 已改文件清单（`file_state`），模型无需重新探测
- 微压缩触发优先级：时间基最先并短路 → `cache_edits` → API 层

- [027 修订 2026-10-05 批3b]（第三方复审 C-12，用户定夺=外部通道定位）：
  session-memory 策略的 summary.md 写方定位为外部输入（手写或外部工具生成，
  shadow 不自动落盘；装配面「存在即传 Some」接线维持 110 修订），最低保真门
  语义归真见 173 同日批3b修订；零构造死变体 `CompactionError::SessionMemory`
  退役删除（腐损磁盘摘要维持回退全量，173 腐损场景语义不变）。
  <!-- lint-ack: decision-coverage — 门语义由 173 保真门场景承载，死变体退役由编译器强制（零构造点），不单列场景 -->

## 边界

### 允许修改
- crates/shadow-core/src/compaction/**
- crates/shadow-provider/src/provider.rs（仅 `ChatRequest` 增列
  skip-serializing 的 `skip_cache_write` 字段）
- crates/shadow-provider/src/anthropic/mod.rs（仅读取该字段构造
  `CacheControlOptions`）
- crates/shadow-cli/src/interactive.rs（`/compact` 路由与 spinner 执行臂）
- crates/shadow-cli/src/run.rs（resume 重建臂）

### 禁止做
- 不把摘要请求写入主缓存命名空间
- 不丢失压缩前已读 / 已改文件清单
- 不并发执行两个压缩轮而不互斥
- [2026-10-05 批3修订 compaction C-7/C-8/C-9] `collapse_span_candidates` 的 keep 区
  边界改 `keep_region_count`（同算术零克隆，行为面与 keep_region.len() 恒等有 parity
  测试）；`generate_inner` 改收 owned 消息（消一次全量拷贝）+ 预截断改头排水 O(n)
  + 指令 prompt 计入预算（预算恰满时摘要请求不再自身 PTL）
- 摘要请求失败时禁止静默吞错降级为截断摘要（必须显式报错）
- [027 修订 2026-09-02] 摘要请求任何路径禁止把会话拍平为单条 user 消息
- [027 修订 2026-09-02] 模型可见 prompt 字面量禁止内联在消费者旁
  （一律入 prompt/assets + texts.rs 单源）
- [027 修订 2026-09-02] 压缩层禁止解析 provider 错误字符串判 PTL
  （一律消费 `ProviderError::PromptTooLong` 类型化变体）

## 完成条件

### Rule: compaction-run — 压缩轮

场景: 自动触发压缩（critical）
  标签: critical
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  假设 上下文接近 `autocompactThreshold`
  当 继续处理请求
  那么 触发压缩轮且事件流含 `pre_compact` / `post_compact`

场景: 阈值轮点亮活体压缩标志（2026-09-29b 修订新增）
  测试:
    过滤: test_threshold_round_lights_compaction_active_flag
    层级: 单元
  假设 一个阈值算术退化（必然触发）的会话与延迟响应的摘要 provider
  当 阈值轮驱动期间并发采样活体标志
  那么 标志在摘要请求期间为真、轮后为假（成功臂清位）
  并且 轮产生 Compaction 事件（采样非空转）

场景: 摘要上限 20k
  测试:
    过滤: test_summary_cap_20k
    层级: 单元
  假设 一个超长上下文
  当 生成摘要
  那么 摘要 token 数不超过 `20k`

场景: session-memory 优先
  测试:
    过滤: test_session_memory_first
    层级: 单元
  假设 存在磁盘 summary.md 且可保留 ≥10k tok
  当 触发压缩
  那么 先尝试 session-memory 压缩而非全量

### Rule: cache-friendly — 缓存友好

场景: 摘要请求形态（027 修订）
  测试:
    过滤: test_llm_summary_request_carries_instruction_and_skip_cache_write
    层级: 单元
  假设 全量压缩触发且带操作者焦点文本
  当 LLM 摘要生成器发起一次性请求
  那么 请求显式 `skip_cache_write`，尾部指令携带摘要指令与焦点文本

场景: 摘要请求不拍平（027 修订 2026-09-02）
  测试:
    过滤: test_llm_summary_preserves_role_structure
    层级: 单元
  假设 可摘要会话含 user 与 assistant 交替多条
  当 预算预截断或直接构建摘要请求
  那么 请求保留原 role 逐条消息、尾部摘要指令、无任何拍平单条 user 形态

场景: 摘要 prompt 资产逐字形态（027 修订 2026-09-02）
  测试:
    过滤: test_compact_summary_prompt_asset_shape
    层级: 单元
  假设 prompt/assets 的摘要 prompt 资产
  当 构建 `getCompactPrompt` 等价物（含与不含操作者指令两形态）
  那么 含禁工具前言与尾注、9 段结构头、指令中位插入；生产常量与资产逐字一致

场景: 摘要正文后处理（027 修订 2026-09-02）
  测试:
    过滤: test_compaction_summary_strips_analysis_and_formats
    层级: 单元
  假设 生成正文含 `<analysis>` 草稿块与 `<summary>` 结构块
  当 正文进入重建
  那么 analysis 块剥离、summary 块改写为 `Summary:` 标题形态

场景: PTL 精确丢头有界重试（027 修订 2026-09-02）
  测试:
    过滤: test_llm_summary_prompt_too_long_precise_retry
    层级: 单元
  假设 摘要请求遇类型化 `PromptTooLong { used, limit }`
  当 精确计算丢量自最旧整条丢弃重试
  那么 丢弃量覆盖 gap、保留尾部消息、总次数不超过 `MAX_SUMMARY_ATTEMPTS`

场景: PTL gap 解析失败回退丢 20%（027 修订 2026-09-02）
  测试:
    过滤: test_llm_summary_ptl_fallback_drops_twenty_percent
    层级: 单元
  假设 类型化错误缺 used 或 limit 字段
  当 进入重试
  那么 自最旧丢弃 20% 可摘要消息且至少 1 条、不超过总数减 1

场景: PTL 非类型化 400 不再折半（027 修订 2026-09-02）
<!-- lint-ack: verification-metadata-suggestion — mock provider 单测无真实外部 I/O，「400」字样触发启发式误报（004/021 同例） -->
  测试:
    过滤: test_llm_summary_non_ptl_error_surfaces_immediately
    层级: 单元
  假设 摘要请求遇非 PTL 错误（如 401 / 429 / 网络错误）
  当 处理
  那么 立即上抛不重试不折半

场景: auto 压缩连续失败熔断（027 修订 2026-09-02）
  测试:
    过滤: test_auto_compact_circuit_breaker_after_consecutive_failures
    层级: 单元
  假设 auto 触发的压缩轮连续失败达 `MAX_AUTO_COMPACTION_FAILURES`
  当 下一回合达到阈值
  那么 不发起 provider 调用直接跳过且回合正常继续

场景: 熔断后 manual /compact 不受限（027 修订 2026-09-02）
  测试:
    过滤: test_manual_compact_not_gated_by_auto_breaker
    层级: 单元
  假设 熔断已开
  当 操作者手动 `/compact`
  那么 压缩轮照常执行

场景: 任一轮成功重置熔断计数（027 修订 2026-09-02）
  测试:
    过滤: test_auto_compact_breaker_resets_on_success
    层级: 单元
  假设 熔断计数已有累计失败
  当 一轮 auto 压缩成功
  那么 计数归零且后续失败须重新累计

场景: 失败与停转全观测（027 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_auto_compact_failures_and_trip_are_observable
    层级: 单元
  假设 auto 压缩连续失败并达到熔断
  当 失败发生与熔断达成
  那么 每次失败发 `compaction_failed` 事件且熔断达成发一次性 `compaction_breaker_open` 事件、成功轮后旗标复位

场景: 摘要资格过滤单属主（027 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_llm_summary_generators_share_eligibility_rule
    层级: 单元
  假设 会话含系统/工具载荷/旧摘要/真实轮次
  当 过滤可摘要消息
  那么 仅真实轮次存活且生成器侧辅助与 `compact()` 用同一谓词

场景: 摘要正文落盘（027 修订）
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  假设 全量压缩完成
  当 构造 Compaction 事件
  那么 事件携带摘要正文且正文可逆重建摘要消息

场景: 摘要正文落盘（027 修订）
  测试:
    过滤: test_auto_compaction_trigger
    层级: 单元
  假设 全量压缩完成
  当 构造 Compaction 事件
  那么 事件携带摘要正文且正文可逆重建摘要消息

场景: resume 重建压缩后上下文（027 修订）
  测试:
    过滤: test_reconstruct_rebuilds_compacted_context_from_summary
    层级: 单元
  假设 会话事件流含带 summary 的 Compaction 边界
  当 resume 重建消息
  那么 边界前历史丢弃、摘要消息重建、边界后事件在新基座回放

场景: 反污染
  测试:
    过滤: test_anti_pollution
    层级: 单元
  假设 一次性内部请求（内部检索 / 一次性摘要）
  当 发起
  那么 显式 `skip_cache_write` 且不污染主缓存命名空间

场景: 压缩后缓存基线重置
  测试:
    过滤: test_mark_post_compact_resets_cache_baseline
    层级: 单元
  假设 压缩完成
  当 经 `mark_post_compact` 重置缓存基线
  那么 合法降幅不被误报为破缓存

场景: 压缩后文件状态保留
  测试:
    过滤: test_file_state_preserved
    层级: 单元
  假设 压缩前已读 / 已改若干文件
  当 压缩后重建上下文
  那么 `file_state` 文件清单保留且模型无需重新探测

### Rule: micro-compaction — 微压缩

场景: 时间基微压缩短路
  测试:
    过滤: test_time_based_micro_compaction
    层级: 单元
  假设 距上次助手消息超过阈值
  当 触发微压缩
  那么 时间基微压缩优先短路后续 `cache_edits` / API 层阶段

场景: 压缩失败回退全量
  测试:
    过滤: test_compaction_failure_fallback
    层级: 单元
  假设 session-memory 压缩失败
  当 处理
  那么 回退全量压缩且无异常中断

## 排除范围

- 前缀稳定纪律（合约 005）
- 命中率度量与 CI 守卫（合约 020）
