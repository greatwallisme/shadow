spec: task
name: "shadow-051-m1r4-cache-diagnostics"
inherits: project
tags: [m1, review-fix, cache, done]
depends: [shadow-005-cache-discipline, shadow-039-m1r3-cache-prefix-wiring]
estimate: 1d
---
## 意图

处置 M1 第四轮评审发现的缓存诊断与指纹缺陷（VER-A5/K9/30，全部 CONFIRMED）。核心问题：`TurnUsage.is_post_compact`
在唯一记录点硬编码 `false`（agent/mod.rs:511-519），且 `notify_compaction(diagnostics: &mut ...)` 在整 workspace
零生产调用者，AgentLoop 只暴露 `&CacheDiagnostics` 不可变访问，导致压缩后的冷缓存重新预热轮被计入稳态窗口，
破坏 ≥99% 稳态命中率的 CI 门禁判定（诊断 020）；`prefix_fingerprint` 从"哈希对话前缀"改为"哈希 wire 前缀"
（system prompt + current date + tool schema），不再覆盖会话内容，且 `system_prompt` 字段哈希了内嵌 schema 字节的
完整前缀导致 `ToolChanged` 分支不可达（schema 变化被误归因为 SystemPromptChanged）；`PrefixFingerprint` 文档声称
"指纹相等 ⇒ wire 前缀字节相同"在 64 位 FNV-1a 下不成立（碰撞）。修复后压缩轮被正确排除出稳态统计，
缓存破损归因覆盖会话漂移且原因分支可达，文档与哈希强度一致。

<!-- 2026-10-06 批4b CTX-10 归真：意图层「指纹 = wire 前缀（system prompt + current date +
tool schema）」为立约时计划口径；现行 `prefix_fingerprint` 实态 = system_prompt +
tool_schema + model + latches + conversation 节点，current_date 从不进指纹（005
PR-3/D3 两日期源分离后日期只走提示词层）；`ContextManager::wire_prefix` 死面（含日期
的旧构造）已随批4b CTX-10 退役。-->

## 已定决策

- compaction 通知接线：AgentLoop 暴露可变路径（`notify_compaction` 回调或 `mark_post_compact` 转发），
  压缩后下一轮 `TurnUsage.is_post_compact = true`；稳态统计（diagnostics/mod.rs:182,207 过滤）将其排除
  [2026-10-06 批4a DIAG-5 落定] 生产面取 `mark_post_compact` 转发臂；
  `notify_compaction`/`CacheDiagnosticsPrefix` 公有第二入口退役（027 场景
  同批改绑生产面判别）。
- `prefix_fingerprint` 字段语义修正：`system_prompt` 只哈希系统提示字节（不含 schema），`tool_schema` 独立哈希 schema，
  消除两个字段的字节冗余；`attribute` 检查顺序保证 schema 变化命中 `ToolChanged` 分支
- 会话内容漂移可观测：`prefix_fingerprint`（或新增字段）覆盖会话摘要（如最近一条消息字节或会话 token 计数），
  使 resume/steer 导致的会话漂移能归因而非落入 TtlExpired/IdleGap/ServerSide
- `PrefixFingerprint` 文档措辞修正：声明指纹用于变更检测而非字节等价证明；或改用强哈希（若成本可接受）

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/diagnostics/mod.rs
- crates/shadow-core/src/compaction/mod.rs

### 禁止做
- 不改变缓存前缀（system prompt/current date/tool schema）本身的字节构成（第一法则）
- 不引入随机性/时间戳进指纹（需跨轮稳定）
- 不改变 020 稳态命中率 ≥99% 的门禁阈值

## 完成条件

### Rule: post-compact-flagged — 压缩预热轮排除出稳态

场景: 压缩后首轮标记 is_post_compact（critical）
  标签: critical
  测试:
    过滤: test_post_compact_turn_flagged
    层级: 集成
  假设 compaction 已触发
  当 记录压缩后下一轮 TurnUsage
  那么 `is_post_compact` 为 true

场景: 压缩预热轮不计入稳态命中率
  测试:
    过滤: test_post_compact_excluded_from_steady_state
    层级: 单元
  假设 稳态窗口内包含一个 is_post_compact 轮
  当 计算稳态命中率
  那么 该轮被排除

### Rule: fingerprint-cause-accuracy — 指纹归因准确

场景: schema 变化归因为 ToolChanged（critical）
  标签: critical
  测试:
    过滤: test_schema_change_attributed_tool_changed
    层级: 单元
  假设 两轮仅 tool schema 字节不同
  当 attribute 归因
  那么 原因为 `ToolChanged`（非 SystemPromptChanged）

场景: 会话内容变化被归因
  测试:
    过滤: test_conversation_drift_attributed
    层级: 单元
  假设 会话消息被修改（如 resume 丢消息）
  当 attribute 归因
  那么 原因为会话相关原因，而非落入 IdleGap/ServerSide 兜底

### Rule: fingerprint-doc-sound — 指纹文档与强度一致

场景: 文档不声称字节等价
  测试:
    过滤: test_fingerprint_doc_no_byte_equality_claim
    层级: 单元
  当 检查 PrefixFingerprint 文档
  那么 措辞为变更检测用途，不声明"指纹相等 ⇒ 字节相同"

场景: 指纹计算遇空前缀不崩溃
  测试:
    过滤: test_fingerprint_empty_prefix_no_panic
    层级: 单元
  假设 系统提示为空且 schema 为空字节
  当 计算 prefix_fingerprint
  那么 返回确定的指纹值且不 panic

场景: compaction 通知在未接线时安全降级
  测试:
    过滤: test_compaction_notify_missing_is_safe
    层级: 单元
  假设 AgentLoop 未装配 Compactor
  当 触发 compaction 通知路径
  那么 不 panic，且后续轮次 is_post_compact 为 false（不破坏记录）

## 排除范围

- 缓存参数/前缀构建本身的调整（合约 005/039 覆盖）
- 破缓存检测的 server-side/ttl 归因逻辑重构