spec: task
name: "shadow-043-m1r4-tool-pipeline"
inherits: project
tags: [m1, review-fix, security, tooling, done]
depends: [shadow-006-tool-system]
estimate: 2d
---
## 意图

处置 M1 第四轮评审发现的工具管道缺陷（VER-6/7/8/9/10，全部 CONFIRMED）。核心问题：沙箱边界 `check_path` 仅 ReadTool
使用，ls/grep/glob/edit/write/apply_patch 全部绕过边界读写任意路径；所有内建工具在 async BoxFuture 内做阻塞 std::fs IO，
工具超时（tokio timeout）无法抢占阻塞读且占满 worker 线程；bash local_shell 无 `kill_on_drop` 致超时后子进程孤儿化；
spill 路径用未清洗的 provider 控制 call_id 拼接致路径穿越；并行准入无并发上限；混合批次先并行只读后串行状态变更致
同批次写读依赖读到旧数据；串行路径 panic 无保护拖垮整轮；聚合结果预算只计 Inline 导致 spill 结果逃逸 200K 上限；
TodoTool 原地截断写 + 损坏即永久锁死。修复后沙箱边界与权限对全部文件工具生效、超时可抢占、并发有界、panic 不拖垮整轮。

## 已定决策

- 沙箱边界统一：所有触达文件系统的工具（read/ls/grep/glob/edit/write/apply_patch）执行前统一经 `ctx.sandbox.check_path`
  校验目标路径；bash 仍走 `sandbox.exec`
- 阻塞 IO 移出异步：文件工具的文件操作经 `tokio::task::spawn_blocking`（或 `tokio::fs`）执行，保证
  `tokio::time::timeout` 可抢占、不占 worker
- `local_shell` 设置 `kill_on_drop(true)`：超时丢弃 future 时终止子进程
- spill 文件名不直接拼接 call_id：`call_id` 仅保留 `[A-Za-z0-9_-]` 或改用哈希命名，杜绝路径穿越
- 并行准入加并发上限（`tokio::sync::Semaphore`，默认 ≤8）
- 混合批次保持 `original_order` 语义：状态变更工具按原序串行，其依赖读在同一批内可见新写入
- 串行路径加 panic 保护：状态变更工具 panic 被捕获并回填 `tool panicked`，不终止整轮
  [2026-09-27 复审 F-1 修订] 回填文本自本日起携带真实 panic 载荷：稳定前缀
  `tool panicked` 之后接 `: {panic 消息}`（两处捕获点=并行段空槽回填与 barrier 臂，
  均经 `JoinError::into_panic` 提取；既有 `contains("tool panicked")` 断言全部兼容）。
  动机=裸常量使载荷不可观测，回归到任何泛化文案都无法被测试捕获——子代理面
  （187 S-6「panic 载荷可观测」）由此获得真载荷
- 聚合预算计入 spill 结果大小（spill 文件长度计入 aggregate 累计）
- TaskStore 写改原子写（temp 文件 + rename），崩溃不截断；损坏文件可被写侧重建

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/tools/orchestrator.rs
- crates/shadow-sandbox/src/lib.rs

### 禁止做
- 不引入任何无界并发（不出现无 Semaphore 的裸 spawn 扇出）
- 不把权限/沙箱判定逻辑写入 UI 层
- 不修改 `MaterializeResult` 的 spill 触发阈值语义（单结果 50K 默认）

## 完成条件

### Rule: sandbox-boundary-everywhere — 沙箱边界覆盖全部文件工具

场景: 越界 grep 被拦截（critical）
  标签: critical
  测试:
    过滤: test_grep_blocks_out_of_sandbox_path
    层级: 集成
  假设 配置了隔离沙箱（bwrap/container 模式）
  当 通过 grep/glob/ls/edit/write/apply_patch 访问边界外路径 `../../etc/shadow` 且目标路径未经 `ctx.sandbox.check_path` 校验放行
  那么 工具返回边界错误且不触达该路径

场景: 边界内文件工具正常
  测试:
    过滤: test_file_tools_work_inside_sandbox
    层级: 集成
  当 通过 grep/edit/write 访问边界内路径，且 bash 命令经 `sandbox.exec` 在边界内执行
  那么 工具正常执行

### Rule: blocking-io-off-async — 阻塞 IO 不占异步线程

场景: 阻塞读可被超时抢占（critical）
  标签: critical
  测试:
    过滤: test_blocking_read_preempted_by_timeout
    层级: 集成
  假设 存在阻塞式读取目标（FIFO 或慢文件）
  当 调用 read 工具且工具超时设置为短值
  那么 超时生效返回 `tool timed out` 且 tokio worker 未被占用

场景: 常规读延迟不劣化
  测试:
    过滤: test_normal_read_latency_unchanged
    层级: 单元
  当 读取小文件
  那么 返回内容且无额外显著延迟

### Rule: child-process-cleanup — 超时终止子进程

场景: bash 超时后子进程被终止（critical）
  标签: critical
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 集成
  假设 调用 bash 执行 `sleep 3600` 且工具超时为 200ms
  当 超时触发
  那么 返回 `tool timed out` 且 `sh`/`sleep` 进程不再存活

### Rule: spill-path-safe — spill 路径防穿越

场景: 恶意 call_id 不逃逸 spill 目录（critical）
  标签: critical
  测试:
    过滤: test_spill_path_blocks_traversal_call_id
    层级: 单元
  假设 provider 返回 tool_call id 为 `../../var/tmp/x`
  当 结果超限触发 spill
  那么 spill 文件位于 spill_dir 内且不写 `spill_dir/../../var/tmp/x.result.txt`

### Rule: bounded-concurrency — 并行准入有界

场景: 大量并行调用不无限扇出（critical）
  标签: critical
  测试:
    过滤: test_parallel_gate_respects_semaphore_limit
    层级: 集成
  假设 provider 单批发出 200 个只读工具调用
  当 执行该批
  那么 并发任务数不超过上限（≤8）且全部完成

### Rule: batch-order-preserved — 混合批次保序

场景: 写读依赖同批可见（critical）
  标签: critical
  测试:
    过滤: test_write_then_read_same_batch_consistent
    层级: 集成
  假设 单条 assistant 消息含 [write X, read X] 且 `original_order` 已声明
  当 执行该批
  那么 read 工具结果反映 write 之后的内容（非旧内容）

### Rule: serialized-panic-guard — 串行工具 panic 不拖垮整轮

场景: 状态变更工具 panic 回填错误
  测试:
    过滤: test_serialized_tool_panic_backfills_error
    层级: 集成
  假设 一个状态变更工具实现 panic
  当 执行该批
  那么 该工具结果回填 `tool panicked` 且整轮继续

### Rule: aggregate-budget-counts-spilled — 聚合预算计入 spill

场景: 全 spill 结果仍触发聚合降级（critical）
  标签: critical
  测试:
    过滤: test_aggregate_budget_counts_spilled_results
    层级: 集成
  假设 5 个工具各返回 60K 结果（单结果限制 50K，全 spill）
  当 执行该批并应用聚合预算
  那么 聚合累计计入 spill 大小且超出 200K 时降级

### Rule: task-store-atomic-write — 会话任务库原子写（[2026-09-24 质询修订] 原 TodoTool 原子写规则随 174 工具族修订迁移到 TaskStore）

场景: 损坏任务库可被写侧重建
  测试:
    过滤: test_task_store_rebuilds_corrupt_file
    层级: 单元
  假设 会话伴生库文件内容为非法 JSON
  当 调用 TaskCreate
  那么 文件被原子重建为含新任务的合法 JSON（腐损内容按空库起步，不保留坏数据）

场景: 崩溃不残留截断文件
  测试:
    过滤: test_task_store_write_is_atomic
    层级: 单元
  当 写入任务库
  那么 目标路径要么是旧完整内容要么是新完整内容（无中间截断态）且无 .tmp 残留

## 排除范围

- 沙箱模式（LocalDirect/bwrap/Container）自身逃逸审计（合约 032 覆盖）
- 工具 schema 字节稳定性（合约 039 覆盖）