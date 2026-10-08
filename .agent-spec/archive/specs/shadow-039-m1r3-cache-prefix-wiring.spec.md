spec: task
name: "shadow-039-m1r3-cache-prefix-wiring"
inherits: project
tags: [m1, review-fix, cache, done]
depends: [shadow-005-cache-discipline, shadow-020-cache-diagnostics]
estimate: 1d
---
## 意图

处置 M1 第三轮评审发现的 005 缓存纪律层接线缺陷：`ContextManager`（system_prompt 冻结、schema 缓存、
latch、wire_prefix）整层零生产调用者，AgentLoop 手写 `prefix_fingerprint` 且每轮重建工具 schema，
前缀计算双路径漂移。修复后 AgentLoop 的请求前缀与指纹经 `ContextManager` 单源构建，schema 序列化
会话内一次缓存，前缀稳定性机制真正生效。

## 已定决策

- AgentLoop 持有 `ContextManager`：build_request 的 schema 经 `tool_schema` 缓存取字节、消息前缀经
  `wire_prefix` 构建；`prefix_fingerprint` 改为读取同一缓存不重建
- 双路径收敛：agent/mod.rs 内嵌的 fingerprint 逻辑删除或委托，指纹计算的唯一实现位于
  `context/`（或 diagnostics 共享模块），`fnv1a` 收敛为单一公共实现（配合合约 041）
- 消息不可变纪律接线：MessageStore 的 `mark_sent`/`try_mutate` 在 AgentLoop 的 assistant 消息
  推送路径生效

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/context/mod.rs
- crates/shadow-core/src/diagnostics/mod.rs
- crates/shadow-core/src/lib.rs

### 禁止做
- 不改变 wire prefix 的字节内容（system prompt + current date + tool schema 的顺序与格式不变）
- 不引入缓存键无关的随机字节进前缀
- 不删除 ContextManager 的现有公开 API（诊断与测试依赖）

## 完成条件

### Rule: context-manager-wired — AgentLoop 经 ContextManager 构建前缀

场景: 请求经 ContextManager 单源构建（critical）
  标签: critical
  测试:
    过滤: test_agent_loop_uses_context_manager_wire_prefix
    层级: 集成
  假设 AgentLoop 已装配 ContextManager
  当 运行一个 turn 并检查请求构建路径
  那么 schema 字节与消息前缀均来自 `ContextManager` 且 agent/mod.rs 无独立重建

场景: schema 会话内缓存生效
  测试:
    过滤: test_schema_cache_hit_no_rebuild
    层级: 单元
  假设 同一 toolset 下连续两轮请求
  当 比较两轮的 schema 序列化调用次数
  那么 第二次调用命中缓存不重新序列化

场景: 工具集变化使缓存失效
  测试:
    过滤: test_schema_cache_invalidates_on_toolset_change
    层级: 单元
  假设 注册新工具改变 toolset
  当 请求 schema
  那么 返回新的 schema 字节且前缀随之变化
<!-- 2026-10-06 批4b CTX-10 随迁注：上两场景判别机制改绑 `tool_schema` 缓存字节面
（「前缀随之变化」= 请求前缀面，由 prefix-stability 规则的请求捕获场景承载）；
原经 `ContextManager::wire_prefix` 的对比随该死面退役（测试选择器名不变）。
「wire prefix」措辞的三场景（跨轮稳定 / fingerprint 一致 / 单源构建）已于
005 修订 CTX-3 改绑真实请求面，测试本体不再消费 wire_prefix。-->

### Rule: prefix-stable-across-turns — 前缀跨轮稳定

场景: wire prefix 跨轮字节稳定
  测试:
    过滤: test_wire_prefix_stable_across_turns
    层级: 集成
  假设 同一会话连续两轮无任何变化
  当 比较两轮的 wire prefix 与指纹
  那么 字节完全相同

场景: fingerprint 与 wire prefix 一致
  测试:
    过滤: test_fingerprint_matches_wire_prefix
    层级: 集成
  假设 一轮请求完成
  当 比较 prefix_fingerprint 与 wire_prefix 的哈希
  那么 指纹与 wire_prefix 内容一致且经同一实现计算

### Rule: message-immutability-enforced — 消息不可变生效

场景: 发送后 assistant 消息不可变
  测试:
    过滤: test_sent_assistant_message_immutable_in_loop
    层级: 集成
  假设 一轮已把 assistant 消息标记为已发送
  当 尝试修改该消息
  那么 返回 `SentMessageImmutable` 错误且内容不变

## 排除范围

- 缓存命中率指标计算（合约 020 覆盖）
- compaction 的缓存隔离语义（合约 027 覆盖）
