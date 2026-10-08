spec: task
name: "shadow-085-m2-hooks-async-rewake-nonblocking"
inherits: project
tags: [m2, review-fix, hooks, class-level, done]
depends: [shadow-079-m2-hooks-decision-semantics]
estimate: 0.5d
---

## 意图

处置 M2 二轮评审发现的**asyncRewake 阻塞化缺陷**（079 修复自身引入）：`shadow-hooks/src/runner.rs:245`
`HookMode::AsyncRewake` 分支 dispatch 后 `rx.await` 等待后台钩子完成（最长其整个 timeout）才返回
summary——「后台」钩子被串行化为事实上的同步阻塞，违背 013「async hooks do not block」与 079
决策文本「后台执行完成后…记录并上浮」的后台前提。`config_change` 配 asyncRewake 钩子（timeout=60s、
睡 60s）时宿主 run 挂起 60s，与 Sync 模式仅剩状态标签差异；`dispatch_async` 自身文档注释仍声称
"never blocks the flow"，代码与注释直接矛盾。本合约把「rewake 记录**事后上浮**、run 不等待后台
完成」固化为 runner 不变量，079 的 rewake 可观测语义（记录存在、可区分 plain Async）保持不变。

## 已定决策

- **run 循环不等待后台完成**：`AsyncRewake` 分支删除 `rx.await`；dispatch 与 plain Async 同为
  fire-and-forget spawn，rewake 记录由 spawned task 在完成时**追加**到 `HookRunSummary.rewakes`
  共享可变引用（`Arc<Mutex<Vec<RewakeRecord>>>`，summary 持同一 Arc 的克隆），宿主读取 summary
  时看到「截至读取时」已完成的后台记录（读时快照语义，v1 不做完成通知/订阅机制——079 已定
  「不引入重新入队执行流」边界维持）。
- **HookExecution 状态标签维持 SpawnedAsync**：`AsyncRewake` 的 execution 仍记
  `HookStatus::SpawnedAsync`（079 既有语义：dispatch 即返回），可区分性由 `rewakes` 字段承载
  （`test_plain_async_no_rewake` 断言的正是这一点，不回归）。
- **文档注释与代码对齐**：`dispatch_async` 注释更新为「完成时向共享 sink 追加记录；run 不等待
  完成快照读取」，消除与 079 决策文本的矛盾表述；`HookRunSummary.rewakes` 字段文档注明
  「读时快照，非完成等待语义」。
- **家族测试（类级）**：新增三态家族测试——`config_change + asyncRewake(睡 100ms)` 的 run 在
  远小于 100ms 内返回（非阻塞断言：run 耗时 < 50ms）、睡眠完成后（`tokio::time::sleep(200ms)`
  后）summary.rewakes 含该记录（事后上浮断言）、plain Async 无记录（既有负例扩展到非阻塞
  dispatch 语义）。三态覆盖「dispatch 非阻塞 / 记录事后到达 / 无 rewake 不产生记录」全家族。
- 既有行为零变化：`test_asyncrewake_records_rewake_signal` 与 `test_plain_async_no_rewake` 的
  **断言语义**不变（前者需适配：由「run 返回即含记录」改为「dispatch 后等待后台完成窗口再读
  summary」——断言目标仍是 rewakes 含该记录，等待方式属测试实现细节）。
- **超时与失败语义不回归**：后台失败/超时仍走 tracing::warn + `outcome` 措辞家族
  （`failed:` / `timeout after`），不上浮为决策（async 不阻塞决策，013 语义）。
- **rewake 记录存储有帽（2026-09-23 审核修订）**：共享存储过 `REWAKE_RECORD_CAP`（256）
  丢最旧——每次 asyncRewake 钩子完成恰好追加一条，长会话不无界增长、快照保持廉价
  （与 core 钩子诊断留痕 `HOOK_DIAGNOSTIC_CAP` 同一有界纪律）；对外字段形状不变。

## 边界

### 允许修改
- crates/shadow-hooks/src/runner.rs（AsyncRewake 分支非阻塞化 + dispatch_async 签名/注释 + 测试）
- crates/shadow-hooks/src/event.rs（仅当 RewakeRecord 需要注释对齐；预期零结构变化）
- crates/shadow-hooks/src/lib.rs / registry.rs（仅当 rewakes 共享容器需 re-export；预期零结构变化）
- crates/shadow-hooks/src/tests.rs、crates/shadow-hooks/tests/four_kinds.rs（三态家族测试 + 既有测试适配）

### 禁止做
- 不改 `HookRunSummary` 对外字段形状（`rewakes: Vec<RewakeRecord>` 类型不变；内部改为读时
  快照的实现细节不外泄——若需 `Arc<Mutex<...>>` 归一化，以 Deref/序列化面保持 Vec 兼容）
- 不引入完成通知/订阅/channel 外泄机制（079 已定「不引入重新入队执行流」，本合约只改等待
  语义，不新增唤醒机制）
- 不改 Sync / plain Async 路径行为（仅 AsyncRewake 分支变化）
- 不改 `HookStatus::SpawnedAsync` 标签语义（079 既有）
- 不改 rewake 后台失败/超时的 outcome 措辞家族

## 完成条件

### Rule: async-rewake-nonblocking — rewake 上浮不阻塞宿主 run

场景: asyncRewake dispatch 非阻塞（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_dispatch_nonblocking
    层级: 单元
  假设 asyncRewake 钩子睡眠 100ms（timeout 更长），宿主计时
  当 `run` 执行该钩子的 dispatch 流程
  那么 run 在 50ms 内返回（非阻塞断言；后台完成远慢于 run 返回）

场景: rewake 记录事后到达 summary（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_record_arrives_after_completion
    层级: 单元
  假设 asyncRewake 钩子睡眠 100ms
  当 run 返回后宿主等待 200ms 再读 summary.rewakes
  那么 含该记录（event/matcher/outcome 字段齐全，事后上浮语义）
  并且 plain Async 对照组无记录（可区分性不回归）

场景: 既有 rewake 可观测语义不回归（负例）
  测试:
    过滤: test_plain_async_no_rewake
    层级: 单元
  当 既有 `test_plain_async_no_rewake` 与适配后的
    `test_asyncrewake_records_rewake_signal` 运行
  那么 均通过（rewake 与 plain Async 可区分；记录含 event/matcher/outcome）

场景: 后台失败与超时 outcome 措辞不回归（负例）
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 钩子分别以非零退出与超时（sleep 超过 timeout）结束
  当 宿主等待后台完成后读 summary.rewakes
  那么 失败例 outcome 含 `failed:` 家族、超时例含 `timeout after` 家族
  并且 决策仍为 Continue（async 不上浮决策，013 语义不回归）

场景: dispatch_async 注释与代码一致（负例）
  测试:
    过滤: test_asyncrewake_dispatch_nonblocking
    层级: 单元
  当 守卫读 runner.rs 的 dispatch_async 文档注释
  那么 不含「never blocks the flow」类与代码矛盾的绝对化表述（注释描述读时快照语义）

场景: rewake 记录存储有帽
  测试:
    过滤: test_rewake_store_caps_at_limit
    层级: 单元
  假设 共享存储已有 `REWAKE_RECORD_CAP` 条记录
  当 再追加新记录
  那么 存储长度保持 `REWAKE_RECORD_CAP` 且最旧记录先被丢弃（有界纪律，长会话不无界增长）
