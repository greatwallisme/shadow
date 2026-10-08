spec: task
name: "shadow-127-m4-child-output-cap-drain-semantics"
inherits: project
tags: [m4, review-fix, class-level, core, sandbox, hooks, lua, done]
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

R8 复评五项 CONFIRMED 修订吸收（原决策缺陷，原地修订）：(1) **期限权威错位**——orchestrator
外层 `tokio::time::timeout(ctx.timeout, ...)` 自 tool.run 起算，内层 deadline 自 spawn 后起算，
同值时外层必然先到期 drop 工具 future，「超时返回有界部分输出」分支生产不可达（测试形状≠
生产形状，新维度=期限权威）；(2) **收割脱期限**——两流 EOF 后 `child.wait()` 无界（探针实证：
`exec >&- 2>&-; sleep 2` 形状 300ms 期限实测 2.003s、伪装自然结束）；(3) **gate 未接线**——
`CoreSandboxGate::exec` 固定 30s `SANDBOX_RUN_TIMEOUT`，忽略 `ctx.timeout`；(4) **cap 形状
未定形**——hooks 每流独立 cap 与 core 合计 cap 被误判为漂移，需按收集面形状定形；(5) **lua
家族缺口**——shadow-lua `spawn_reader` 的 `read_to_end` 无字节 cap（时间界只封时长不封内存），
122/127 家族表漏枚举。

**机制维度推演（强制前置③）**：cap 语义 = 内存上界（cap 锁存即停止缓冲）+ 操作完整性（截断
不等于终止——排空到自然结束，exit/success 保留真实）+ 时间上界（排空与收割均落在收集期限内，
杀灭权归 126 进程组守卫）+ 期限权威（内层期限必须先于外层 drop 触发，否则优雅超时路径被
抢占）+ 家族全表（core/sandbox/hooks/lua 四面同构）。「cap 锁存即 kill」与「排空/收割无限
等待」互为正反半完成形态；「外层 drop 抢先内层期限」是第三种半完成形态（期限权威失效）。

## 已定决策

- **截断后排空（单源语义）**：`collect_child_output` 在 cap 锁存后停止缓冲（丢弃后续数据），
  但**继续读取两流直到 EOF**——与 shadow-ssh `collect_capped`/`finish_capped_output` 同族语义；
  **collect 自身不再 `start_kill`**——杀灭权移交调用方守卫（126 的进程组守卫 + 工具/沙箱运行
  超时统一终止）。
- **success/exit_code 保留真实**：自然结束（两流 EOF + 期限内 `child.wait()` 返回）时
  `exit_code` 真实、`success = exit_code 成功`——**即使 truncated 也保留**（截断 ≠ 失败，
  truncated 标记独立表达截断事实）；仅当运行超时中止（排空期限或收割期限触发）时
  success=false。`ChildOutput.success` 字段语义为「命令结果成功且未被超时中止」。
- **期限权威与收割储备（R8 修订，处置期限错位+收割脱期限）**：收集器内部从 `run_timeout`
  预留收割储备——`REAP_RESERVE = min(500ms, run_timeout / 2)`，收集期限 = 收集开始 +
  `run_timeout - REAP_RESERVE`；排空循环与 EOF 后的收割共用该期限（排空 `sleep_until(deadline)`、
  收割 `timeout_at(deadline)`，收割超时同样置 `timed_out = true`）。由此：内层期限先于外层
  orchestrator drop 触发（spawn 延迟 δ < 储备），daemonize 形状（EOF 后进程仍存活）的收割
  也有界——收集总时长 ≤ `run_timeout - REAP_RESERVE`。
- **期限接线全表（R8 新增，处置 gate 未接线）**：`SandboxGate::exec` trait 签名增加
  `timeout: Duration` 参数；`BashTool` 两分支同缝传 `ctx.timeout`（local 分支经
  `local_shell(command, cwd, ctx.timeout)`，sandbox 分支经 `gate.exec(command, cwd, ctx.timeout)`）；
  `CoreSandboxGate::exec` 调 `run_with_timeout(argv, timeout)`——沙箱生产路径不再固定
  `SANDBOX_RUN_TIMEOUT`，与 local 路径期限语义对称。
- **cap 两形状定形（R8 定形，处置形状误判）**：收集面按返回形状分两类——**合并面**（core
  `collect_child_output`：stdout+stderr 交错合并为单一字符串）用**合计 64KiB 单 cap**；
  **分离面**（hooks `collect_hook_output`：两流分别返回，stdout 是 JSON 公告通道不可被 stderr
  挤占）用**每流独立 64KiB cap**。两形状是按面定形的既定语义，非漂移。
- **hooks 入家族**：shadow-hooks `run_process` 的收集为分离面 cap 收集（每流 64KiB + 截断
  marker），hooks 不依赖 core（依赖方向）。[2026-09-23 审核修订] cap 常量下沉
  `shadow-protocol` 单源（`CHILD_OUTPUT_CAP_BYTES`，与 `TRUNCATION_MARKER` 同处），三面
  re-export/import 同一常量——文本孪生与三向文本相等守卫退役。
- **lua 入家族（R8 新增，处置家族缺口）**：shadow-lua `shadow.process` 的 `spawn_reader`
  读缓冲加每流 64KiB cap（cap 后继续排空到 EOF 丢弃数据，marker 标注截断）；[2026-09-23
  审核修订] lua 同样 import protocol 单源常量，不再持有本地孪生。
- **防漂移守卫四面扫描面（2026-09-23 审核修订，原「三向四面」）**：`test_child_output_collection_guard`
  的**扫描面保留**（四面生产源码无裸 `wait_with_output` / 无 cap 收集面，缺 cap 必红）；
  常量文本相等断言退役——常量已在 protocol 单源，消费面不可能漂移出一个自己不拥有的值。
- **零回归纪律（R8 修订）**：122 既有场景原样通过——`test_local_shell_output_capped`、
  `test_shell_infinite_output_truncated`、`test_sandbox_unbounded_output_capped` 有界返回与
  死亡断言不变；043 的 `test_bash_timeout_kills_child` 断言期望从 Inline "tool timed out"
  更新为优雅超时路径结果（错误输出 + 进程组杀灭）——这是期限权威修复的**目标行为**，非回归。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs（collect_child_output 期限权威+收割储备 + SandboxGate
  调用点接线 + 测试；2026-10-05 批2修订：POST_CAP_GRACE 单源在此或 protocol 导出面）
- crates/shadow-ssh/src/lib.rs（2026-10-05 批2修订：exec 收流循环宽限臂 + 超时
  部分输出错误面 + 测试，第三方复审 SS-N1/N2）
- crates/shadow-core/src/tools/mod.rs（SandboxGate trait 签名增 timeout 参数）
- crates/shadow-sandbox/src/lib.rs（CoreSandboxGate 接线 run_with_timeout + 排空语义 + 测试）
- crates/shadow-sandbox/tests/sandbox.rs（守卫四面三向 + gate 期限注入 + 收割期限组杀测试）
- crates/shadow-hooks/src/runner.rs（cap 收集 + 测试）
- crates/shadow-hooks/tests/（cap 测试）
- crates/shadow-lua/stdlib/process.rs（spawn_reader cap + marker）
- crates/shadow-lua/stdlib/tests.rs（cap 测试）

### 禁止做
- 不允许 cap 锁存即 kill 子进程（必须排空到自然结束；杀灭只能经运行超时路径）
- 不允许 truncated 时一律 success=false（自然结束的截断必须保留真实 exit/success）
- 不允许任何无超时的排空或收割路径（EOF 后 `child.wait()` 必须受 `timeout_at` 期限约束）
- [2026-10-05 批2修订] 不允许任何收流面在 cap 锁存后无宽限挂满整个 tool 期限
  （128 R9 修订明文；第三方复审 SS-N1/N2 实证 ssh `exec` 是家族里唯一残留：
  远端 `yes` 类不朽生产者挂满 2min EXEC_TIMEOUT 且超时丢弃已收集的部分输出）——
  ssh `exec` 补 `POST_CAP_GRACE` 宽限臂（常数自 protocol/core 单源引入，
  不在本 crate 自建）+ 超时返回携带部分输出的错误面（marker 标注进工具错误面）
- 不允许内层期限迟于或等于外层 drop 触发（必须预留 `REAP_RESERVE` 收割储备）
- 不允许收集面使用固定常量期限（gate exec 必须经参数注入 `ctx.timeout` 期限）
- 不允许 hooks 或 lua 保留裸 `wait_with_output` / 无 cap 的 `read_to_end` 收集面
- 不允许 core 与 hooks 与 lua 的 cap 常量或 marker 文本漂移（三向一致性守卫必红即回归）

## 完成条件

### Rule: finite-large-output-succeeds — 有限大输出自然结束成功
场景: 输出超限的有限命令自然完成（critical）
  测试:
    过滤: test_local_shell_large_output_success
    层级: 单元
  假设 命令输出 200KiB 后自然结束（`awk 'BEGIN{for(i=0;i<100000;i++)print "line " i}'`）
  当 经 local_shell 收集
  那么 返回 success=true
  并且 exit_code 为 0
  并且 输出 ≤ cap + marker 长度且含截断 marker

场景: 沙箱同构语义
  测试:
    过滤: test_sandbox_large_output_success
    层级: 集成
  假设 LocalDirect 沙箱运行输出 200KiB 后自然结束的命令
  当 经 Sandbox::run 收集
  那么 返回 exit_code=0 且输出含截断 marker（操作未被中止）

### Rule: deadline-authority — 期限权威与收割有界
场景: 生产路径内层期限先于外层 drop（critical）
  测试:
    过滤: test_bash_deadline_inner_returns_partial
    层级: 单元
  假设 orchestrator 以 ctx.timeout=500ms 执行 bash `yes`（带唯一 token）
  当 工具执行完成
  那么 结果为携带截断 marker 的有界错误输出（非 Inline "tool timed out"——`REAP_RESERVE`
      使内层期限先于外层触发，部分输出得以返回）
  并且 pgrep 断言流式进程已经组杀终止

场景: daemonize 形状收割有界
  测试:
    过滤: test_collect_child_output_daemonize_reap_bounded
    层级: 单元
  假设 命令关闭自身 stdio 后继续运行（`exec >&- 2>&-; sleep 2`）且 run_timeout=300ms
  当 经 collect_child_output 收集
  那么 timed_out=true（EOF 后收割受 `timeout_at` 期限约束）
  并且 总耗时 < 1s（收集总时长 ≤ run_timeout - REAP_RESERVE + 误差）

场景: 沙箱收割期限触发组杀
  测试:
    过滤: test_sandbox_daemonize_reap_deadline
    层级: 集成
  假设 LocalDirect 沙箱以 run_timeout=300ms 运行 `sh -c "exec >&- 2>&-; sleep 1300"`
  当 收集期限在收割阶段触发
  那么 返回 deadline 错误（timed_out 路径，非固定 30s 等待）
  并且 pgrep 断言 sleep 已被进程组守卫终止（126 收割触发点）

### Rule: gate-timeout-wiring — 沙箱 gate 期限注入
场景: gate exec 期限可注入
  测试:
    过滤: test_gate_exec_timeout_injectable
    层级: 集成
  假设 CoreSandboxGate 包装 LocalDirect 沙箱
  当 以 timeout=300ms 调用 gate.exec("sleep 5", cwd, timeout)
  那么 返回 deadline 错误且耗时 < 2s（`SandboxGate::exec` 经参数注入期限，
      非固定 `SANDBOX_RUN_TIMEOUT` 30s）

### Rule: streaming-bounded-by-run-timeout — 流式命令经运行超时终止
场景: 流式命令有界返回且最终被杀灭
  测试:
    过滤: test_local_shell_streaming_run_timeout
    层级: 单元
  假设 命令无限输出（`yes`）且工具超时为 500ms
  当 经 local_shell 收集
  那么 返回 success=false
  并且 输出 ≤ cap + marker 长度且含截断 marker
  并且 pgrep 断言 yes 已终止（经超时路径组杀）

场景: 截断后继续排空的输出量不回流
  测试:
    过滤: test_collect_child_output_drain_discards
    层级: 单元
  假设 命令先输出 200KiB 再输出 200KiB（有限，`awk 'BEGIN{for(i=0;i<200000;i++)print}'`）
  当 经 collect_child_output 收集
  那么 返回输出 ≤ cap + marker 长度（排空阶段数据被丢弃，不回流缓冲）
  并且 success=true、exit_code=0

### Rule: hooks-in-family — hooks 收集入 cap 家族（分离面形状）
场景: hook 输出超限截断且 hook 正常完成
  测试:
    过滤: test_hook_run_output_capped
    层级: 集成
  假设 hook 命令输出 200KiB 后以退出码 0 结束
  当 经 run_process 收集
  那么 返回输出 ≤ 每流 cap + marker 长度且含截断 marker（分离面每流独立 cap）
  并且 hook 退出码为 0（截断不改变退出码语义）

### Rule: lua-in-family — lua 进程收集入 cap 家族
场景: lua 进程输出有界截断且成功保留
  测试:
    包: shadow-lua
    过滤: test_shadow_process_output_capped
    层级: 单元
  假设 lua 脚本执行 `shadow.process.run_with_timeout("yes | head -c 200000", 5)`
      （有限 200KB 输出，超每流 cap）
  当 经 spawn_reader 收集
  那么 成功返回（截断不是失败）且输出 ≤ 64KiB + marker 长度
  并且 输出含截断 marker

### Rule: family-guard — 家族守卫四面扫描（常量单源）
场景: 家族守卫扫描面与常量单源
  测试:
    过滤: test_child_output_collection_guard
    层级: 集成
  当 检查 core/sandbox/hooks/lua 四面生产源码
  那么 无裸 `wait_with_output` / 无 cap 的收集面（四面同族必红规则）
  并且 cap 常量与截断 marker 单源于 `shadow-protocol`（`CHILD_OUTPUT_CAP_BYTES` /
  `TRUNCATION_MARKER`），core 与 hooks 与 lua 均消费同一常量、不再持有文本孪生

### Rule: zero-regression — 122/043 行为不变（目标行为更新除外）
场景: 122 既有场景原样通过
  测试:
    过滤: test_local_shell_output_capped
    层级: 单元
  当 运行 122 的流式 cap 场景
  那么 原样通过（`test_local_shell_output_capped`、`test_shell_infinite_output_truncated`、
      `test_sandbox_unbounded_output_capped` 有界返回与死亡断言不变）

场景: 043 超时组杀期望更新为目标行为
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 单元
  当 orchestrator 以 200ms 超时执行 bash `sleep 3600`
  那么 结果为优雅超时路径（错误输出而非 Inline "tool timed out"）
  并且 pgrep 断言 sleep 孙进程已被组杀（043 孤儿纪律不回归）

<!-- lint-ack: verification-metadata-suggestion — 输出长度/标记/退出码/耗时由命令夹具与 Instant 计算验证 -->
<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（有限成功/期限权威/gate 接线/流式超时/家族/回归）分组 -->
<!-- lint-ack: decision-coverage — cap 两形状与家族守卫两决策的场景实际存在（hook capped 场景明示分离面每流 cap、family-guard 场景覆盖四面扫描面与常量单源），匹配器只扫决策首行 backtick 与场景步骤文本故未命中 -->
<!-- lint-ack: observable-decision-coverage — 同上：family-guard 场景即该决策的可观测验证（守卫扫描面红绿+常量单源消费面核对） -->
<!-- lint-ack: external-io-error-strength — gate 期限注入场景用真实 LocalDirect 沙箱执行 sleep 5 并以耗时断言验证，非 mock -->
