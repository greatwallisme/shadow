spec: task
name: "shadow-040-m1r3-test-hygiene"
inherits: project
tags: [m1, review-fix, tests, done]
depends: [shadow-002-core-loop, shadow-006-tool-system]
estimate: 0.5d
---
## 意图

处置 M1 第三轮评审发现的测试与工具卫生缺陷：`test_task_tool_lifecycle_events_reach_parent_stream`
的断言 `event.turn_id == event.turn_id` 恒真（同义反复，子代理事件重标验证为空）；测试临时目录
无 Drop guard 在 panic 时残留（违反「delete temp files immediately」）；任务库对损坏数据的静默吞没。修复后断言真实有效、测试资源自动清理、损坏数据
可观测不丢失。[2026-09-24 质询修订] 原 TodoTool todo.json 韧性面随 174 工具族修订迁移到会话任务库。

## 已定决策

- 恒真断言替换：子代理事件重标测试改为断言每个事件 turn_id 等于父 turn 的 turn_id（引用父 turn
  字符串而非事件自身）
- 临时目录统一 Drop guard：测试用 temp 目录统一经带 Drop 清理的 guard 创建（对照 credential.rs 的
  `TempFileGuard` 模式），panic 路径同样清理
- 任务库数据韧性 [2026-09-24 质询修订换 TaskStore 面]：边界纯读对损坏 JSON 按空库处理且零写盘（不覆盖不损坏），写路径降级重建，合法文件行为不变

## 边界

### 允许修改
- crates/shadow-core/src/agent/mod.rs（tests 模块）
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-rollout/src/store.rs（tests 模块，如引用 guard 模式）
- crates/shadow-cli/tests/**

### 禁止做
- 不删除或弱化现有断言（只修复恒真断言本身）
- 不新增第三方测试依赖
- 不改变会话任务库文件的格式稳定性（174 决策为准）

## 完成条件

### Rule: meaningful-assertions — 断言真实有效

场景: 子代理事件重标断言有效（critical）
  标签: critical
  测试:
    过滤: test_drained_event_turn_id_retagged
    层级: 单元
  假设 子代理 drain 事件原 turn_id 为 `child`
  当 汇入父 turn（turn_id 为 `turn-1`）事件流
  那么 每个事件被断言 turn_id 等于 `turn-1`，事件自身取值不再参与断言

### Rule: temp-cleanup — 测试临时目录自动清理

场景: 测试目录经 guard 清理
  测试:
    过滤: test_temp_dir_guard_cleans_on_drop
    层级: 单元
  假设 经 guard 创建临时目录并写入文件
  当 guard 被 drop（含 panic unwind）
  那么 目录与文件被删除且不留残留

场景: 全部测试 temp 目录经 guard 创建
  测试:
    过滤: test_no_unguarded_temp_dir_in_tests
    层级: 单元
  假设 shadow-core 测试模块存在若干 `temp_dir()` 调用
  当 扫描这些调用的清理机制
  那么 每处创建均伴随 Drop guard 或等价清理机制

### Rule: task-store-resilience — 会话任务库数据韧性（[2026-09-24 质询修订] 原 todo.json 韧性规则随 174 工具族修订迁移）

场景: 损坏任务库边界读不覆盖（critical）
  标签: critical
  测试:
    过滤: test_task_store_corrupt_read_never_writes
    层级: 单元
  假设 会话伴生库文件内容为非法 JSON
  当 提醒边界纯读路径读取
  那么 按空库处理且文件字节零改动

场景: 合法任务库正常读写
  测试:
    过滤: test_task_store_valid_json_roundtrip
    层级: 单元
  假设 任务库含两条任务
  当 读取后新增一条再写回
  那么 文件含三条任务且原两条内容不变

## 排除范围

- 其他测试文件的资源泄漏审计（超出本合约范围，另行评审）
- 任务库文件的并发写语义
