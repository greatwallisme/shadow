spec: task
name: "shadow-133-m4-tool-deadline-spawn-race-fix"
inherits: project
tags: [m4, fix, core, tooling, deadline, race, done]
depends:
  - shadow-127-m4-child-output-cap-drain-semantics
  - shadow-128-m4-ssh-sdk-wiring-test-shape
estimate: 0.5d
---

## 意图

`cargo test --workspace` 在基线 HEAD 确定性失败两例（clean worktree 实证，非 132 引入）：

- `test_bash_timeout_kills_child`（`sleep 3719`，ctx.timeout=200ms，修复后对齐 500ms）
- `test_bash_deadline_inner_returns_partial`（`yes 127auth-tk`，ctx.timeout=200ms）

**根因已实证（临时插桩测量）**：`collect_child_output` 的 inner 排空 deadline 在 **spawn 之后**锚定
（`Instant::now() + run_timeout - reap_reserve`），而 orchestrator 的 outer drop
（`tokio::time::timeout(ctx.timeout, tool.run(...))`）在 **execute 起点**锚定；本机 spawn `sh` 实测
~78ms，而 `reap_reserve(200ms) = 50ms`——spawn 延迟吃光 reserve margin，inner（spawn 后 +150ms =
~228ms）恒晚于 outer（200ms），outer 先到 → 返回「tool timed out」，graceful 排空路径被抢占。
这不是 flake：spawn 延迟 > reserve 时在任何机器上都会确定性复现。

修复方向（对齐 127 注释自述的契约「the collector reserves `REAP_RESERVE` off the caller's deadline」）：
**inner deadline 锚定提前到 spawn 之前**——reserve 覆盖整个 pre-collection 阶段（权限评估+spawn），
inner 恒先于同预算 outer，与 spawn 延迟无关。reserve 公式（`min(100ms)/2`）语义不变。
（2026-09-15 再修订）spawn 竞速修复后，同族竞速在**另一相位**复现：post-deadline teardown
（组杀+收割）墙钟在满载调度下超过 50ms reserve，outer 裸超时 drop 反超——reserve 公式经 128 R9
再修订为 `min(500ms)/2`（详见 shadow-128 储备有界缩放决策条），锚定结构不变。

## 已定决策

- **`collect_child_output` 签名改为接收绝对 deadline**：`(child, deadline: tokio::time::Instant,
  run_timeout: Duration)`——deadline 由调用方在 **spawn 之前** 计算
  （`Instant::now() + run_timeout.saturating_sub(reap_reserve(run_timeout))`）；`run_timeout` 仍用于
  post-cap grace（`min(POST_CAP_GRACE, run_timeout)`）与 reap 边界（`timeout_at(deadline, wait)`）。
- **`local_shell` 在 spawn 前计算 deadline** 并传入——spawn 延迟不再侵蚀 reserve；若 spawn 本身已
  超 deadline（`sleep_until(过去时刻)` 立即触发），collect 立即 `timed_out` 返回，由调用方组杀——
  语义正确（deadline 确实已过），无 panic。
- **reserve 公式**：`reap_reserve(run_timeout) = run_timeout.min(500ms) / 2`（2026-09-15 经 128 R9
  再修订；原 127 冻结的 `min(100ms)/2` 在满载下 teardown 完整性失守，证据与推导见 128 决策条）。
- **既有测试语义保持**：128 三处直接调用点以相同公式在 spawn 前计算 deadline 传入，断言不变——
  由场景「既有 128 期限语义不回归」「既有 128 grace 语义不回归」「既有 cap 排空语义不回归」
  逐一绑定验证。
- **新回归测试（形状：不依赖真实 spawn 快慢，确定性）**：`test_collect_child_output_deadline_anchored_before_spawn`
  ——锚定 deadline 后故意 sleep 80ms（模拟慢 spawn）再 collect，断言返回时刻≈锚定 deadline
  （而非 deadline+80ms 被推迟），且 timed_out——锁死「deadline 不被 spawn 后移」的结构。
- **测试预算对齐 500ms**（根因实证的第二重发现）：本机 spawn `sh` 实测 62~196ms 且**阻塞 async
  worker**——inner deadline 在 spawn 完成前无法触发，200ms 预算被 spawn 单独即可耗尽（outer 必然
  抢占，与锚定无关）。128 同族 partial-output 测试已用 500ms；`test_bash_timeout_kills_child` 对齐
  500ms（断言原样：无「tool timed out」、ok=false、pgrep 无残留）。实测 62~200ms 延迟下 5/5 通过。
- **泄漏治理**：修复前失败运行泄漏的探针进程（`sleep 3719`/`yes 127auth-tk`）会污染后续 pgrep 断言
  ——测试运行前清理宿主残留探针进程（pgrep 形状教训：失败运行不得污染环境）。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs（collect_child_output 签名/锚点、local_shell、128 三处测试调用点、
  新增回归测试）
- specs/shadow-133-*.spec.md（本合约自身）

### 禁止做
- 不允许改 `reap_reserve` 公式（2026-09-15 起冻结为 128 R9 再修订版：`min(500ms)/2`）
- 不允许用放宽测试断言/删除测试来「通过」（两例竞速测试断言原样保留）
- 不允许改 sandbox 路径的 exec 期限接线（127 R8 已接线，沙箱有自身 deadline 语义；本合约只修
  local_shell 直连路径——两失败测试均走该路径）
- 不允许改 outer orchestrator 的 `tokio::time::timeout(ctx.timeout, ...)`（预算语义不变）
- 不允许动 132 已提交内容（TUI/探针不回归；本合约只涉 shadow-core）
- 不允许用 unwrap()/todo!()；计时断言用宽松窗口（并行负载下确定性）

## 完成条件

### Rule: deadline-anchored — 排空 deadline 锚定于 spawn 之前
场景: inner deadline 不随 spawn 后移（确定性回归测试）
  测试:
    过滤: test_collect_child_output_deadline_anchored_before_spawn
    层级: 单元
    替身: 真实 sh 子进程 + 注入式 80ms 延迟
  假设 `collect_child_output` 的 `deadline: tokio::time::Instant` 锚定为 now + 100ms
      （200ms run_timeout 减 100ms reserve，2026-09-15 再修订公式）
  当 以真实 `sh -c "sleep 3719"` 子进程 spawn，随后 sleep 80ms（本机实测 spawn 延迟量级）再收集
  假设 子进程命令为 `sh -c "sleep 3719"`（长时间存活、无输出）
  那么 collect 在 ≈100ms（锚定时刻）返回 timed_out=true——deadline 不被 spawn 延迟后移，
      返回时刻不受注入延迟影响（断言窗口宽松：< 600ms 且不早于锚定前）

场景: 慢 spawn 下 graceful 路径仍胜（原失败回归）
  测试:
    过滤: test_bash_timeout_kills_child
    层级: 集成
  假设 ctx.timeout=500ms 且 spawn 延迟 ≥ 50ms（本机实测 62~196ms，任何 reserve 被吃光的机器；
      预算须清过 spawn 延迟——spawn 阻塞 async worker，inner 在 spawn 完成前无法触发）
  假设 工具命令为 `sh -c "sleep 3719"`（唯一性探针 token，pgrep 不误配环境）
  当 orchestrator 执行该命令
  那么 结果不含「tool timed out」（inner graceful 先于 outer drop），ok=false，组杀后
      `pgrep sleep 3719` 无残留（断言原样保留）

场景: 慢 spawn 下截断 marker 仍胜（原失败回归）
  测试:
    过滤: test_bash_deadline_inner_returns_partial
    层级: 集成
  假设 ctx.timeout=500ms 且 spawn 延迟 ≥ 50ms
  假设 工具命令为 `sh -c "yes 127auth-tk"`（immortal 流式生产者）
  当 orchestrator 执行该命令
  那么 结果含截断 marker、不含「tool timed out」（graceful partial-output 路径可达），
      组杀无残留（断言原样保留）

场景: 既有 128 期限语义不回归
  测试:
    过滤: test_collect_child_output_daemonize_reap_bounded
    层级: 单元
  假设 守护化命令（stdio 立即 EOF 但进程存活）且 run_timeout=300ms
  当 以 spawn 前锚定的 deadline 收集
  那么 timed_out=true 且总耗时 < 1s（reap 仍受同一 deadline 约束，不悬挂）

场景: 既有 128 grace 语义不回归
  测试:
    过滤: test_collect_child_output_post_cap_grace_kills_immortal
    层级: 单元
  假设 10s 期限下 immortal 生产者 `yes`
  当 以 spawn 前锚定的 deadline 收集
  那么 post-cap grace（2s 窗口）仍先于 run deadline 中止、truncated=true（grace 时序不变）

场景: 既有 cap 排空语义不回归
  测试:
    过滤: test_collect_child_output_drain_discards
    层级: 单元
  当 以 spawn 前锚定的 deadline（10s）收集有限超量命令
  那么 退出码保留（Ok(0)）、截断 marker 盖章、drained 字节不重入 buffer（127 断言原样）
