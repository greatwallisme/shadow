spec: task
name: "shadow-088-m2-hooks-rewake-signal-death"
inherits: project
tags: [m2, review-fix, hooks, class-level, done]
depends: [shadow-079-m2-hooks-decision-semantics, shadow-085-m2-hooks-async-rewake-nonblocking]
estimate: 0.5d
---

## 意图

处置 M2 三轮评审确认的 hooks 分类缺陷：`AsyncTask::run`（shadow-hooks/src/runner.rs:774）把 `None` exit code（进程死于信号，SIGKILL/SIGSEGV，或 Windows 上退出码丢失）归为 `Ok(())`，rewake 记录 outcome 为 `ok`——与同文件 sync 路径 `interpret`（runner.rs:511）的语义矛盾，后者明确把 `None` 分类为 **Failed**（"died to a signal ... is a failure, not a successful run"），且 085 修复文档自称 "mirror the sync interpret classification" 实未镜像。本合约把「async outcome 家族与 sync `interpret` 分类逐项对齐」固化为类级不变量，同类「async 路径重实现分类逻辑」复发由结构守卫封死。

## 已定决策

- **`None` exit code 归类为失败**：`AsyncTask::run` 的 match 改为 `Some(0) => Ok(())`，`None` 与非零 `Some(code)` 统一落入 `Err(HookError::CommandSpawn(...))` 家族（错误消息携带 signal-death 语义，消息族 `hook process died to a signal` 对齐 `interpret` 的既有措辞）；`run_command_kind` 的 HTTP 2xx→`Some(0)`、Agent spawn 成功→`Some(0)` 路径不受影响。
- **家族表驱动测试（三态扩展为四态）**：085 既有三态家族测试 `test_asyncrewake_failure_and_timeout_outcomes` 扩展一态——信号死亡（POSIX：`Command::new("kill").args(["-9", "self"])` 等可移植手段，跨 linux/macOS/windows 同源）记 `failed:` 族、非零退出记 `failed:` 族、正常退出记 `ok`、超时记 `timeout after` 族；四态表保持单测试单源。
- **结构守卫（类级封死）**：runner.rs 测试内新增守卫——断言非测试源码中 `AsyncTask` 的 run 路径不存在 `Some(0) | None` 模式（源码级特征封死该回归模式），并断言 `interpret` 与 async outcome 分类共享同一分类真源或语义等价实现（防未来第三份分类副本）。
- 既有语义零变化：`test_asyncrewake_records_rewake_signal` 等 085 家族与决策路径（`apply_decision`/`allowed_decisions`）不动（绑定见「既有语义零回归」场景）。

## 边界

### 允许修改
- crates/shadow-hooks/src/runner.rs（AsyncTask::run 分类 + 守卫测试）
- crates/shadow-hooks/src/tests.rs（四态家族测试扩展）

### 禁止做
- 不改 sync `interpret` 的既有分类（`None` 已是 Failed，是正确范本，只许 async 向其对齐）
- 不改 `Rewakes` 快照语义与 `dispatch_async` 的非阻塞语义（085 定案，非本合约标的）
- 不改 `HookError` 枚举形状（沿用 `CommandSpawn` 变体承载 signal-death 消息族）
- 不引入「宿主读 rewakes 快照」的宿主侧接线（079/085 已裁决 v1 记录并上浮、宿主读取属延迟接线）
- 不在 hooks 引入新依赖

## 完成条件

### Rule: async-classification-alignment — async outcome 与 sync interpret 分类对齐

场景: 信号死亡记 failed（critical）
  标签: critical
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 钩子进程被信号杀死（无退出码）
  当 后台任务完成、宿主读取 rewake 记录
  那么 outcome 归入 `failed:` 族（含 signal-death 语义措辞），绝不记 `ok`

场景: 非零退出记 failed
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 骨架码 `exit 3`
  当 后台任务完成、宿主读取 rewake 讅录
  那么 outcome 归入 `failed:` 族（含退出码语义措辞）

场景: 正常退出记 ok
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 单元
  假设 asyncRewake 骨架码 `exit 0`
  当 后台任务完成、宿主读取 rewake 记录
  那么 outcome 精确等于 `ok`

场景: 超时记 timeout 族
  测试:
    过滤: test_asyncrewake_failure_and_timeout_outcomes
    层级: 集成
  假设 asyncRewake 钩子睡眠超过 per-hook timeout
  当 后台任务超时
  那么 outcome 归入 `timeout after` 族

### Rule: classification-single-source — 分类逻辑单源守卫

场景: Some(0)|None 回归模式被封死
  测试:
    过滤: test_async_classification_single_source
    层级: 守卫
  当 守卫扫描 runner.rs 非测试源码
  那么 `AsyncTask` run 路径不存在 `Some(0) | None` 模式（sync `interpret` 的 None=Failed 语义不被 async 路径重实现为 Ok）

场景: 既有语义零回归
  测试:
    过滤: test_asyncrewake_records_rewake_signal
    层级: 单元
  假设 085 修复后的 hooks 测试基线
  当 全量 hooks 测试执行
  那么 `test_asyncrewake_records_rewake_signal` / `test_plain_async_no_rewake` / `test_asyncrewake_dispatch_nonblocking` / `test_asyncrewake_record_arrives_after_completion` / `test_async_hook_non_blocking` 全部原样通过
