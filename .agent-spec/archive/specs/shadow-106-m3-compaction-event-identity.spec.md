spec: task
name: "shadow-106-m3-compaction-event-identity"
inherits: project
tags: [m3, review-fix, core, protocol, compaction, class-level, event-identity, done]
depends: [shadow-102-m3-compaction-production-trigger]
estimate: 1d
---

## 意图

处置 M3 七轮评审两条 findings：**compaction 事件身份双重违例**——(a) `compaction_events` 硬编码 `seq: 1`（compaction/mod.rs:457），102 驱动把它注入 turn 事件流后与 `TurnStarted`（`next_seq = len + 1` = 1）**每轮必撞**（契约 038 连续单源分配违例）；(b) 驱动路径把 Compaction 事件挂在**真实 turn id** 下，而显式 `/compact` 路径用契约 075 规定的 `compact-<n>` 专用 id 家族——审计投影无法区分自动压缩轮与用户轮；micro 轮还标 `reason="threshold"`（strategy="micro" 自相矛盾，wire 词汇 threshold/session_memory/manual 无 micro 合法词）。

事实链：`compaction_events`（compaction/mod.rs:451-468）`seq: 1` 硬编码；`run_turn` 的 `TurnStarted` 用 `next_seq(events) = events.len() + 1`（agent/mod.rs:165-167、650-658）；`compact_for_turn` 两条驱动路径传当前 `turn_id`（agent/mod.rs:352-357、377-382）；`compact_session` 用 `self.compaction_turn_id()`（agent/mod.rs:552-555）→ `compact-<n>` 家族；protocol 注释声明 reason ∈ threshold/session_memory/manual（event.rs:70）。

**交互推演**：Compaction 事件是 turn 事件流的普通成员——其 `seq` 必须由 `next_seq` 统一分配（事件流单源，任何构造点不得硬编码）；其 `turn_id` 必须延续 075 家族（审计投影的识别键）；wire reason 词汇需为 micro 轮扩展合法值。修复触碰的既有机制：`next_seq`、`compaction_turn_id`、`EventKind::Compaction` 的 reason 词汇（protocol 单源注释）。

## 已定决策

- **seq 由事件流统一分配**：`compaction_events` 签名增加 `seq: u64` 参数（或返回无 seq 的事件壳由调用方分配）；`compact_for_turn` 与 `compact_session` 均经 `next_seq(events)` 分配——compaction 模块不再出现 `seq: 1` 字面量。
- **自动压缩轮沿用 075 家族**：`compact_for_turn` 的 Compaction 事件 `turn_id` 用 `self.compaction_turn_id()`（与 `compact_session` 同一单源），不挂真实 turn id；事件 ts 仍用 `self.clock.now()`。
- **micro 轮 reason 词汇扩展**：wire 词汇增加 `time`（protocol event.rs:70 注释同步为 `threshold/session_memory/manual/time`）；`CompactionReason` 增加 `Time` 变体，`as_str` → `"time"`；micro 驱动路径用 `CompactionReason::Time`，threshold 轮用 `Threshold`，`/compact` 显式轮用 `Manual`——reason 与 strategy 不再自相矛盾。
- **事件身份单源守卫（反向实现捕获力）**：测试断言自动压缩轮事件的 `turn_id` 以 `compact-` 前缀、`seq` 与同轮其他事件连续无重复；结构守卫断言 compaction 生产源码无 `seq: 1` 字面量；撤掉修复（回退硬编码 seq / 真实 turn id）测试必须红。
- **零回归纪律**：102 既有场景原样通过——`test_auto_compaction_fires_in_turn`（其事件断言只按 kind/reason，turn_id/seq 断言为新增维度）、`test_micro_compaction_fires_in_turn`、`test_auto_compaction_once_per_turn`；066 `/compact` 路径 `compact_session` 行为不变。

## 边界

### 允许修改
- crates/shadow-core/src/compaction/mod.rs（compaction_events 签名 + CompactionReason::Time + 测试）
- crates/shadow-core/src/agent/mod.rs（compact_for_turn 事件构造 + 测试）
- crates/shadow-protocol/src/event.rs（reason 词汇注释同步，仅注释不动物理结构）
- crates/shadow-core/src/compaction/tests.rs、crates/shadow-core/src/agent/mod.rs 测试

### 禁止做
- 不允许 compaction 生产源码出现硬编码事件 seq（seq 必须经 next_seq 单源分配）
- 不允许自动压缩轮的 Compaction 事件使用真实 turn id（075 家族单源）
- 不允许 micro 轮事件 reason 与 strategy 矛盾（time 词汇落地后 micro 必须用 Time）
- 不允许把 `compact-<n>` 计数与 `turn-<n>` 计数混用（两计数器语义独立）

## 完成条件

场景: 自动压缩轮事件身份合法（critical）
  测试:
    过滤: test_auto_compaction_event_identity
    层级: 单元
  假设 越阈会话触发自动压缩轮
  当 检查该轮事件流
  那么 Compaction 事件的 turn_id 以 "compact-" 前缀
  并且 事件流内所有 seq 连续且无重复（含 TurnStarted 与 Compaction 事件）
  并且 Compaction 事件的 reason 为 "threshold"

场景: micro 轮 reason 为 time
  测试:
    过滤: test_micro_compaction_event_reason_time
    层级: 单元
  当 时间基 micro 压缩触发
  那么 Compaction 事件 strategy 为 "micro" 且 reason 为 "time"
  并且 事件 turn_id 以 "compact-" 前缀

场景: 显式 /compact 轮 reason 为 manual（零回归）
  测试:
    过滤: test_compact_session_manual_reason_unchanged
    层级: 单元
  当 显式 /compact 命令运行
  那么 Compaction 事件 reason 为 "manual" 且 turn_id 以 "compact-" 前缀
  并且 事件 seq 与前一事件连续

场景: seq 硬编码结构守卫（反向实现捕获）
  测试:
    过滤: test_compaction_seq_not_fixed
    层级: 单元
  当 检查 compaction 生产源码的 compaction_events 构造体
  那么 seq 为调用方传入的参数
  并且 事件体无固定 seq 字面量赋值
  并且 守卫失败即修复回潮（回退固定 seq / 真实 turn id 时本测试报失败）

场景: 协议 reason 词汇包含 time
  测试:
    过滤: test_protocol_compaction_reason_vocab_includes_time
    层级: 单元
  当 检查 shadow-protocol event.rs 的 Compaction 文档注释
  那么 reason 词汇包含 "time"

<!-- lint-ack: verification-metadata-suggestion — 协议词汇场景由结构守卫（字符串断言）计算验证，无外部 I/O 需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按事件身份维度（seq/turn_id/reason/词汇）平铺，维度即规则 -->
