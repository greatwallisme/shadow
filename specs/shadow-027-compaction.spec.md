spec: task
name: "shadow-027-compaction"
inherits: project
tags: [m3, compaction, cache]
depends: [shadow-005-cache-discipline, shadow-026-subagents]
estimate: 6d
satisfies: [REQ-SHADOW-008]
---
## 意图

实现缓存友好的上下文压缩：压缩是一等公民轮次，摘要由 fork 子代理复用父前缀生成（即缓存命中），
并实现 session-memory 优先与微压缩（时间基 / cache_edits / API 层）。

## 已定决策

- 压缩是一等公民轮次：独立 `turn_id`，触发 `pre_compact` / `post_compact` hooks
- 摘要上限 `20k` tokens
- 预算：`effectiveWindow` = model.contextWindow - reservedForSummary(<=20k)；`autocompactThreshold` = effectiveWindow - 13k；输出预留 4k
- session-memory 优先：先基于磁盘 summary.md 压缩（保留 ≥10k tok / ≥5 条消息），不行再全量
- 全量压缩 = 缓存命中：摘要由 fork 子代理生成，复用父会话相同 system+tools+前缀；用 `skipCacheWrite` 等价物不留尾
- 压缩后缓存基线重置：`notifyCompaction` 等价物防误报破缓存
- 反污染：一次性内部请求显式禁用缓存写（`skip_cache_write`）
- 压缩后文件状态保留：保留已读 / 已改文件清单（`file_state`），模型无需重新探测
- 微压缩触发优先级：时间基最先并短路 → `cache_edits` → API 层

## 边界

### 允许修改
- crates/shadow-core/src/compaction/**

### 禁止做
- 不把摘要请求写入主缓存命名空间
- 不丢失压缩前已读 / 已改文件清单
- 不并发执行两个压缩轮而不互斥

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

场景: fork 共享前缀命中
  测试:
    过滤: test_fork_shared_prefix_hit
    层级: 单元
  假设 全量压缩触发
  当 fork 子代理生成摘要
  那么 摘要请求复用父会话 system+tools+前缀且经 `skipCacheWrite` 不留尾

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
