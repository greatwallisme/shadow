spec: task
name: "shadow-027-compaction"
inherits: project
tags: [m3, compaction, cache]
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

## 已定决策

- 压缩是一等公民轮次：独立 `turn_id`，触发 `pre_compact` / `post_compact` hooks
- 摘要上限 `20k` tokens
- 预算：`effectiveWindow` = model.contextWindow - reservedForSummary(<=20k)；`autocompactThreshold` = effectiveWindow - 13k；输出预留 4k
- session-memory 优先：先基于磁盘 summary.md 压缩（保留 ≥10k tok / ≥5 条消息），不行再全量
- [027 修订 2026-09-01] 摘要生成 = 一次性 LLM 请求（`LlmSummaryGenerator`，直调
  `Provider::stream_chat`）：输入为 keep-eligible 会话 + 摘要指令；请求显式
  `skip_cache_write: true` 不留缓存尾（原「fork 子代理复用父前缀=缓存命中」
  决策在此修订，理由见意图段）；`TruncatingGenerator` 降为无 provider 场景回退
- 摘要请求反污染面：`ChatRequest.skip_cache_write`（serde skip-serializing，
  wire 零变化）→ anthropic 适配器据此移动 message marker
- [027 修订 2026-09-01] 摘要正文落盘：`Compaction` 事件增列
  `summary: Option<String>`（serde Option 缺省、旧文件零迁移；带 summary 的
  事件 `min_session_version = 7`，`CURRENT_SESSION_VERSION` 随之 bump）；
  resume 由 CLI `reconstruct_messages` 从事件重建压缩后上下文（修复原缺陷：
  resume 忽略 Compaction 事件、重放全部父链原始事件，压缩对重启后的会话无效）
- [027 修订 2026-09-01] `/compact [instructions]`：操作者焦点文本经
  `route_submit` → `compact_session(instructions)` → 摘要生成指令尾部的
  `Additional Instructions:` 块进入生成输入
- PTL 处理（provider 无 prompt-too-long 分类）：请求前按
  `context_window - 20k - 4k` 预算预截断（保新去旧）；`Upstream{400}` 保守
  折半截头重试，至多 `MAX_SUMMARY_ATTEMPTS = 3` 次，耗尽即报错绝不静默
- `/compact` 执行臂本地 spinner（无进度条——摘要是一次 LLM 请求无中间进度）：
  header 活动指示器点亮 `compacting {elapsed}`，完成后 timeline 折叠只剩
  `Compacted X → Y tokens` 一条 notice（claude-code 对齐，用户已定夺）
- 压缩后缓存基线重置：`notifyCompaction` 等价物防误报破缓存
- 反污染：一次性内部请求显式禁用缓存写（`skip_cache_write`）
- 压缩后文件状态保留：保留已读 / 已改文件清单（`file_state`），模型无需重新探测
- 微压缩触发优先级：时间基最先并短路 → `cache_edits` → API 层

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
- 摘要请求失败时禁止静默吞错降级为截断摘要（必须显式报错）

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

场景: 400 折半重试有界（027 修订）
  测试:
    过滤: test_llm_summary_halves_input_on_400_retry
    层级: 单元
  假设 摘要请求遇保守 400
  当 折半输入重试
  那么 重试输入减半且总次数不超过 `MAX_SUMMARY_ATTEMPTS`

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
    过滤: test_notify_compaction_reset
    层级: 单元
  假设 压缩完成
  当 经 `notifyCompaction` 重置缓存基线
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
