spec: task
name: "shadow-126-m4-sandbox-process-tree-kill"
inherits: project
tags: [m4, review-fix, sandbox, class-level, done]
depends: [shadow-032-linux-sandbox, shadow-122-m4-subprocess-output-cap-class]
estimate: 1d
---

## 意图

处置 M4 六轮评审 finding：**`Sandbox::run` 超时/截断路径只杀直接子进程，不杀进程树**——
spec 122 原文「超时 kill 进程组」直接违反（sandbox lib.rs:296 超时路径 `child.kill().await`
仅直接子进程，builder 未设 `process_group(0)`）。实测形状：`CoreSandboxGate` 以
`sh -c <cmd>` 路由（真命令是孙进程），`sh -c "sleep 1000"` 30s 超时后 sh 被杀、sleep 孤儿
跑满 1000s；`sh -c "yes > /dev/null"` 静默孙进程永不产生 pipe 输出、永不触发输出 cap，成为
无限孤儿。对照 `local_shell` 已有 `ProcessGroupGuard`（`kill -9 -- -pgid` 组杀），沙箱路径
缺同构守卫——这是 043 孤儿纪律在沙箱面的同类缺陷。

**机制维度推演（强制前置③）**：进程树清理 = 建组（子进程领独立进程组，`process_group(0)`）+
守卫生命周期（RAII 覆盖 run 全程，超时与截断两路径都组杀）+ 模式差异显式化（LocalDirect/
Bubblewrap 组杀可行，Container 容器内进程树不归本进程组——必须显式声明限制而非假装清理）。
三者缺一即半完成形态——尤其是「只 kill 直接子进程就报完成」是本次评审抓到的半完成形态本体。

## 已定决策

- **LocalDirect 模式**：`Sandbox::run` 对子进程设 `process_group(0)`，并全程持有与
  `local_shell` 同构的进程组守卫（RAII，Drop 时 `kill -9 -- -pgid`）；超时路径与输出截断
  路径均在守卫 Drop 时组杀——两条路径覆盖到同一守卫（不允许路径分支分别处置）。
  （覆盖：`test_sandbox_timeout_kills_process_group` / `test_sandbox_drain_timeout_kills_process_group`）
- **Bubblewrap 模式**：bwrap 为直接子进程；wrap 命令确保 `--die-with-parent` 语义（若未带则
  补上），守卫组杀 bwrap 进程组作为兜底——内层进程随 bwrap 死亡为第一机制，组杀为第二机制。
- **Container 模式**（`test_sandbox_container_timeout_honest`）：容器内进程树不归 runtime
  进程组——v1 显式**排除**（见排除范围）：超时/截断时 kill 直接子进程（runtime）并继续，残余
  容器进程由容器运行时策略管理；**禁止**「kill runtime 即声称进程树已清理」的假装完成形态
  （错误文本不宣称清理完成）。
- **可测性**：`Sandbox::run` 增加显式超时参数（默认 `SANDBOX_RUN_TIMEOUT`，测试传短超时如
  500ms），使超时路径可在测试内触发（不允许测试等 30s 真实超时）。
  （覆盖：`test_sandbox_run_timeout_parameter`）
- **与 127 的接口**：127 把输出截断改为「截断后排空 + 排空超时」，排空超时是新的杀灭触发点——
  126 的进程组守卫必须覆盖该触发点（守卫持有期 = 从 spawn 到 run 返回，排空超时在守卫持有期内
  由 127 侧触发组杀或由守卫 Drop 兜底）。R8 复评新增：**EOF 后收割超时**是第二触发点（127 收割
  储备期限在 `child.wait()` 阶段触发，daemonize 形状命令），守卫覆盖范围不变——`timed_out`
  返回路径无论排空还是收割阶段触发，均走同一 `drop(guard)` 组杀 + `kill` + `wait` 收割序列。
- **Windows 零警告纪律（R8 新增）**：守卫的 Windows cfg（no-op `ProcessGroupGuard`）不得产生
  dead_code 警告——非 unix 分支的 `group_guard` 构造恒为 `None`（构造即无调用），实现须以
  `#[cfg_attr(...)]` 或直接不在 Windows 分支声明未用构造器等方式保证 `cargo check --target
  x86_64-pc-windows-gnu` 零警告（多平台同源零警告是 workspace 硬约束）。
- **零回归纪律**：032/122 既有场景原样通过——`test_sandbox_unbounded_output_capped`（流式
  命令有界返回 + 子进程死亡断言）、`test_sandbox_wrap_command`、`test_local_direct_stderr_combined`。

## 边界

### 允许修改
- crates/shadow-sandbox/src/lib.rs（process_group + 进程组守卫 + 超时参数 + 测试）
- crates/shadow-sandbox/tests/sandbox.rs（超时/截断组杀探针测试）

### 禁止做
- 不允许超时或截断路径只 kill 直接子进程（必须组杀，pgrep 探针断言孙进程死亡）
- 不允许 Container 模式声称进程树已清理（残余由运行时管理，错误文本不宣称清理完成）
- 不允许移除 `local_shell` 既有 ProcessGroupGuard 语义（043 纪律不回归）
- 不允许测试依赖真实 30s 超时（必须可注入短超时）
- 不允许 Windows 目标构建产生任何警告（dead_code 亦违规，交叉编译零警告为硬约束）

## 完成条件

### Rule: local-direct-group-kill — LocalDirect 超时组杀
场景: 超时路径杀灭进程树（critical）
  测试:
    过滤: test_sandbox_timeout_kills_process_group
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 500ms
  当 运行 `sh -c "sleep 1000"`（无输出，触发运行超时）
  那么 返回超时错误（`test_sandbox_timeout_kills_process_group` 断言 `process_group(0)` 组杀）
  并且 pgrep 断言 sleep 与 sh 均已终止（孙进程不孤儿）

场景: 截断后排空阶段超时杀灭进程树
  测试:
    过滤: test_sandbox_drain_timeout_kills_process_group
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 500ms（运行超时覆盖排空阶段，见 127 时间上界决策）
  当 运行 `sh -c "yes > /dev/null"`（静默孙进程，无 pipe 输出）
  那么 返回超时/截断错误（`test_sandbox_drain_timeout_kills_process_group` 断言）
  并且 pgrep 断言 yes 与 sh 均已终止

场景: 收割阶段期限触发同样组杀（R8）
  测试:
    过滤: test_sandbox_daemonize_reap_deadline
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 300ms
  当 运行 `sh -c "exec >&- 2>&-; sleep 1300"`（EOF 后进程仍存活，收割期限触发）
  那么 返回 deadline 错误（timed_out 路径，见 127 收割储备决策）
  并且 pgrep 断言 sleep 已被进程组守卫终止（收割触发点与排空触发点同守卫覆盖）

### Rule: bwrap-tree-cleanup — Bubblewrap 内层随死
场景: bwrap 内层进程随 bwrap 死亡
  测试:
    过滤: test_sandbox_bwrap_tree_cleanup
    层级: 集成
  假设 沙箱为 Bubblewrap 模式
  当 运行 `sh -c "sleep 1000"` 且超时触发
  那么 bwrap 被终止后内层 sleep 一并终止（--die-with-parent 语义 + 组杀兜底，
      `test_sandbox_bwrap_tree_cleanup` 断言）

### Rule: run-timeout-param — 超时显式可注入
场景: 超时参数生效
  测试:
    过滤: test_sandbox_run_timeout_parameter
    层级: 集成
  假设 沙箱为 LocalDirect 模式且超时参数为 300ms
  当 运行 `sleep 5`
  那么 返回超时错误而非等待 5 秒（`test_sandbox_run_timeout_parameter` 断言
      `SANDBOX_RUN_TIMEOUT` 参数化）

场景: Container 模式超时错误不宣称清理完成
  测试:
    过滤: test_sandbox_container_timeout_honest
    层级: 集成
  假设 沙箱为 Container 模式且超时参数为 300ms
  当 运行 `sleep 5`
  那么 返回超时错误（`test_sandbox_container_timeout_honest` 断言）
  并且 错误文本不宣称容器内进程树已清理

### Rule: zero-regression — 032/122 行为不变
场景: 既有场景原样通过
  测试:
    过滤: test_sandbox_unbounded_output_capped
    层级: 集成
  当 运行 032/122 的流式 cap 与 wrap/合并输出场景
  那么 原样通过（`test_sandbox_unbounded_output_capped`、`test_sandbox_wrap_command`、
      `test_local_direct_stderr_combined` 不变）

<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（组杀/随死/超时参数/回归）分组 -->
<!-- lint-ack: verification-metadata-suggestion — 进程树死亡由 pgrep 探针与超时错误计算验证 -->
<!-- lint-ack: decision-coverage — Windows 零警告纪律无法以 linux 测试进程内的 cargo test 场景表达，由 CI 交叉编译检查（cargo check --target x86_64-pc-windows-gnu）验证 -->
<!-- lint-ack: observable-decision-coverage — 同上：交叉编译零警告即该决策的可观测验证 -->
<!-- lint-ack: output-mode-coverage — 本合约对象是进程树杀灭机制而非输出模式，输出断言已由 127 的 cap 场景承载 -->
