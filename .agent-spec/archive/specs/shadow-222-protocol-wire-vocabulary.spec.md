spec: task
name: "shadow-222-protocol-wire-vocabulary"
inherits: project
tags: [protocol, wire, vocabulary, done]
depends: []
estimate: 0.5d
---
## 意图

shadow-protocol 自己的 wire 词汇演进守卫：memory 面事件（memory_saved /
memory_stale_reminder）进入会话 JSONL 词汇表时的 additive 注册纪律。
事件词汇表单源在本 crate（HLD §2）；2026-09-24 合约重划把该场景自
shadow-180 迁回宿主 crate，本合约自此成为 protocol crate 的 lifecycle 锚点，
未来 protocol 宿主的跨面场景各有其主。

## 已定决策

- wire 词汇演进纯 additive：新事件只增不改语义；`v24` 步注册为
  header-identity 迁移（无变换）；`v25` 步注册为 `todo_updated`
  （[2026-09-24 质询修订] 174 任务变更快照事件，serde roundtrip 场景由
  174 `test_wire_v25_todo_updated_roundtrip` 承载，本合约不重复断言）
- `memory_saved` 不进审计投影；`memory_stale_reminder` 进审计投影
  （模型实收内容可追）
<!-- lint-ack: error-path — 单面词汇注册合约；词汇拒绝/破坏性变更面由 034 契约冻结与迁移线拥有，此处不重复宣告 -->

## 边界

### 允许修改
- crates/shadow-protocol/**

### 禁止做
- 不做 wire schema 的破坏性变更（词汇只增不改语义）
- 不在 shadow-protocol 之外自建事件清单（单源纪律）

## 完成条件

### Rule: wire-vocabulary — 词汇 additive 注册

场景: wire v24 纯 additive 注册（2026-09-23 三次修订新增）
  测试:
    过滤: test_wire_v24_additive_kinds_roundtrip
    层级: 单元
  当 序列化/反序列化 memory_saved 与 memory_stale_reminder 事件并查迁移注册
  那么 v24 步注册为 header-identity、两变体 serde roundtrip、审计面含
  MemoryStaleReminder（模型实收内容可追）而 MemorySaved 不进审计

## 排除范围

- 各消费面（TUI 渲染 / 审计投影 / CLI 落盘）的场景归宿主 crate 合约
