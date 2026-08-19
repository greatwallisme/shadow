spec: task
name: "shadow-127-m4-child-output-cap-drain-semantics"
inherits: project
tags: [m4, review-fix, class-level, core, sandbox, hooks]
depends: [shadow-122-m4-subprocess-output-cap-class, shadow-126-m4-sandbox-process-tree-kill]
estimate: 1d
---

## 意图

处置 M4 六轮评审 finding：**64KiB cap 锁存即 kill，中止有限但输出大的命令**——`collect_child_output`
在 cap 锁存的同一时刻 `start_kill`（tooling/mod.rs:239），(64KiB, 4MiB] 区间（旧 052 cap 的有效
成功区间）内本可自然完成的命令（`cargo build` 警告流、`git diff` 大 diff、`tar -xvf`）被中途
杀死：操作中断留半成品、`success=false` 让模型把「本该成功」当成失败且无法区分「流式无界」与
「有限但大」。同族对照：shadow-ssh 的 exec 是「截断但继续排空」——cap 锁存后丢弃数据、channel
排到自然结束、ExitStatus 保留（120 修复）；本地收集面与远端收集面语义不一致，本次统一为同一
语义。

同时处置家族范围缺陷：122 的家族守卫只扫 core+sandbox 两文件，shadow-hooks 的
`run_process` 仍用裸 `wait_with_output()` 无界收集（runner.rs:658）——同 OOM 类面未入家族。

**机制维度推演（强制前置③）**：cap 语义 = 内存上界（cap 锁存即停止缓冲）+ 操作完整性（截断
不等于终止——排空到自然结束，exit/success 保留真实）+ 时间上界（排空由调用方运行超时终止，
杀灭权归 126 进程组守卫）+ 家族全表（core/sandbox/hooks 三面同构）。「cap 锁存即 kill」是本次
抓到的半完成形态本体；「排空阶段无限等待」是反向半完成形态（必须由调用方超时兜底）。

## 已定决策

- **截断后排空（单源语义）**：`collect_child_output` 在 cap 锁存后停止缓冲（丢弃后续数据），
  但**继续读取两流直到 EOF**——与 shadow-ssh `collect_capped`/`finish_capped_output` 同族语义；
  **collect 自身不再 `start_kill`**——杀灭权移交调用方守卫（126 的进程组守卫 + 工具/沙箱运行
  超时统一终止）。
- **success/exit_code 保留真实**：自然结束（两流 EOF + `child.wait()` 返回）时 `exit_code` 真实、
  `success = exit_code 成功`——**即使 truncated 也保留**（截断 ≠ 失败，truncated 标记独立表达
  截断事实）；仅当运行超时中止（未来被 drop）时 success=false。`ChildOutput.success` 字段语义
  修订为「命令结果成功且未被超时中止」，不再把 truncated 一律当失败。
- **时间上界**：排空阶段无独立超时常量——由调用方既有运行超时统一终止（`local_shell` 走工具
  `ctx.timeout` 未来 drop → kill_on_drop + 进程组守卫 Drop 组杀；沙箱走 126 的 run 超时参数）；
  「排空无限等待」禁止（任何路径不得出现无超时的排空循环）。
- **hooks 入家族**：shadow-hooks `run_process` 的收集改为与 core 同构的 cap 收集（64KiB + 截断
  marker），hooks 不依赖 core（依赖方向），故实现为同构本地函数；**cap 常量一致性守卫**断言
  core 与 hooks 两处常量文本相等（防漂移）。
- **家族守卫扩展**：既有 `test_child_output_collection_guard` 扫描面从 core+sandbox 扩展到
  shadow-hooks 生产源码——任何裸 `wait_with_output()`/无 cap 收集面必红。
  （覆盖：`test_child_output_collection_guard`）
- **零回归纪律**：122 既有场景原样通过——`test_local_shell_output_capped`（流式命令有界返回 +
  截断 marker + 子进程死亡）、`test_shell_infinite_output_truncated`（cat /dev/zero 有界返回）、
  `test_sandbox_unbounded_output_capped`（有界返回 + marker + 死亡断言）——流式命令最终仍被杀灭
  （经运行超时而非 cap 锁存），有界断言不变。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs（collect_child_output 排空语义 + ChildOutput.success 语义
  + local_shell 接线 + 测试）
- crates/shadow-sandbox/src/lib.rs（排空语义接线 + 测试）
- crates/shadow-hooks/src/runner.rs（cap 收集 + 测试）
- crates/shadow-hooks/tests/（cap 测试）
- specs/shadow-122-m4-subprocess-output-cap-class.spec.md（仅当 122 完成条件与 127 语义冲突时按
  修订纪律更新引用场景——本合约不修改 122 本身）

### 禁止做
- 不允许 cap 锁存即 kill 子进程（必须排空到自然结束；杀灭只能经运行超时路径）
- 不允许 truncated 时一律 success=false（自然结束的截断必须保留真实 exit/success）
- 不允许任何无超时的排空循环（排空必须落在调用方运行超时内）
- 不允许 hooks 保留裸 wait_with_output 收集面（家族全表含 hooks）
- 不允许 core 与 hooks 的 cap 常量漂移（一致性守卫必红即回归）

## 完成条件

### Rule: finite-large-output-succeeds — 有限大输出自然结束成功
场景: 输出超限的有限命令自然完成（critical）
  测试: test_local_shell_large_output_success
  假设 命令输出 200KiB 后自然结束（`awk 'BEGIN{for(i=0;i<100000;i++)print "line "i}'`）
  当 经 local_shell 收集
  那么 返回 success=true
  并且 exit_code 为 0
  并且 输出 ≤ cap + marker 长度且含截断 marker

场景: 沙箱同构语义
  测试: test_sandbox_large_output_success
  假设 LocalDirect 沙箱运行输出 200KiB 后自然结束的命令
  当 经 Sandbox::run 收集
  那么 返回 exit_code=0 且输出含截断 marker（操作未被中止）

### Rule: streaming-bounded-by-run-timeout — 流式命令经运行超时终止
场景: 流式命令有界返回且最终被杀灭
  测试: test_local_shell_streaming_run_timeout
  假设 命令无限输出（`yes`）且工具超时为 500ms
  当 经 local_shell 收集
  那么 返回 success=false
  并且 输出 ≤ cap + marker 长度且含截断 marker
  并且 pgrep 断言 yes 已终止（经超时路径组杀）

场景: 截断后继续排空的输出量不回流
  测试: test_collect_child_output_drain_discards
  假设 命令先输出 200KiB 再输出 200KiB（有限，`awk 'BEGIN{for(i=0;i<200000;i++)print}'`）
  当 经 collect_child_output 收集
  那么 返回输出 ≤ cap + marker 长度（排空阶段数据被丢弃，不回流缓冲）
  并且 success=true、exit_code=0

### Rule: hooks-in-family — hooks 收集入 cap 家族
场景: hook 输出超限截断且 hook 正常完成
  测试: test_hook_run_output_capped
  假设 hook 命令输出 200KiB 后以退出码 0 结束
  当 经 run_process 收集
  那么 返回输出 ≤ cap + marker 长度且含截断 marker
  并且 hook 退出码为 0（截断不改变退出码语义）

场景: hooks 无裸收集面（家族守卫扩展）
  测试: test_child_output_collection_guard
  当 检查 shadow-hooks 生产源码（`test_child_output_collection_guard` 守卫扫描面扩展）
  那么 无裸 `wait_with_output` 收集面（与 core/sandbox 同族必红规则）
  并且 `CHILD_OUTPUT_CAP_BYTES` 常量在 core 与 hooks 两处文本一致

### Rule: zero-regression — 122 行为不变
场景: 122 既有场景原样通过
  测试: test_local_shell_output_capped
  当 运行 122 的流式 cap 场景
  那么 原样通过（`test_local_shell_output_capped`、`test_shell_infinite_output_truncated`、
      `test_sandbox_unbounded_output_capped` 有界返回与死亡断言不变）

<!-- lint-ack: verification-metadata-suggestion — 输出长度/标记/退出码由命令夹具与收集结果计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（有限成功/流式超时/家族扩展/回归）分组 -->
