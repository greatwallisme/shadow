spec: task
name: "shadow-122-m4-subprocess-output-cap-class"
inherits: project
tags: [m4, review-fix, core, class-level, resource, done]
depends: [shadow-032-linux-sandbox]
estimate: 0.5d
---

## 意图

处置 M4 四轮评审资源 finding 的 core 侧：**子进程输出收集无界**——`Sandbox::run` 用 `Command::output()`
无 cap 无超时地缓冲子进程 stdout+stderr（产出无限输出的工具如 `sh -c 'yes'` 可耗尽 agent 内存直至 OOM），
`local_shell` 路径同族（契约 043 的进程组 kill 只解决孤儿进程，不解决缓冲无界）。与 120 的 SSH 无界缓冲
同机制——本合约以**类级约束**收口 core 侧全部子进程输出收集面。

事实链：`Sandbox::run`（sandbox/lib.rs:267-291）`Command::output().await` 无字节 cap；`CoreSandboxGate::exec`
（400-412）→ `run` → 无超时；`local_shell`（tooling/mod.rs:690+）同用 output 式收集。tool-result 预算
（spill/截断）只在**完整收集之后**生效——收集期本身无界即缺陷。

**收集面家族表（强制前置①）**：core 侧子进程输出收集点全集 = `Sandbox::run` + `local_shell` +
未来新增任何 spawn 面（守卫扫生产源码全部 `Command::` 收集调用）——家族表点名，任何一面缺 cap 即半完成。

## 已定决策

- **共享 cap 收集辅助（单源）**：`crates/shadow-core/src/tooling/` 新增 `collect_child_output` 辅助——
  以字节 cap 读取子进程输出（超限截断 + 显式截断标记），cap 常量与工具单结果上限对齐
  （`CHILD_OUTPUT_CAP_BYTES = 64 * 1024`，单源常量）。
- **两收集面改走辅助**：`Sandbox::run` 与 `local_shell` 的输出收集全部经该辅助——收集期前设 cap，
  超限截断不 OOM；`Sandbox::run` 同时补进程级超时（对齐上下文超时语义，超时 kill 进程组）。
- **结构守卫（家族表钉死）**：守卫断言 core 生产源码中所有 `Command::` 子进程收集调用点均经
  cap 辅助或自带 cap（扫 `Command::new` 出现面与 `output()` 直调缺席面）——新增无 cap 收集面必红。
- **零回归纪律**：032 既有场景原样通过——`test_local_direct_stderr_combined`（Sandbox::run 正常路径
  合并输出语义不变）、`test_shell_infinite_output_truncated`（bash 工具无界输出有界返回不变）、
  `test_core_gate_routes_through_sandbox`（gate 路由不变）——仅超限行为新增。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/（collect_child_output 辅助 + local_shell + 测试）
- crates/shadow-sandbox/src/lib.rs（run 走辅助 + 超时 + 测试）
- crates/shadow-sandbox/tests/sandbox.rs（cap 测试）

### 禁止做
- 不允许任何子进程输出收集点在收集期前无 cap（家族表点名：Sandbox::run / local_shell / 未来新增面）
- 不允许 cap 放在完整收集之后（半完成形态：spill/预算后置不构成 cap）
- 不允许删除 032 既有正常路径断言（零回归）

## 完成条件

场景: 沙箱内无限输出截断（critical）
  测试:
    过滤: test_sandbox_unbounded_output_capped
    层级: 集成
  假设 沙箱内执行持续产出输出的命令（如 `yes`）
  当 Sandbox::run 执行
  那么 返回输出（stdout+stderr 合并）≤ cap 字节
  并且 输出含截断标记（进程不 OOM）

场景: local_shell 大输出截断
  测试:
    过滤: test_local_shell_output_capped
    层级: 单元
  假设 本地命令产出超过 cap 的输出
  当 local_shell 执行
  那么 返回输出 ≤ cap 字节
  并且 输出含截断标记

场景: spawn 失败返回错误（异常路径）
  测试:
    过滤: test_child_collect_spawn_failure_errors
    层级: 集成
  假设 子进程无法启动（命令不存在/路径非法）
  当 收集辅助执行
  那么 返回明确错误（不 panic 不挂起）

场景: 收集面家族守卫
  测试:
    过滤: test_child_output_collection_guard
    层级: 集成
  当 检查 core 生产源码
  那么 全部 Command:: 子进程收集调用经 cap 辅助或自带 cap
  并且 无裸 `Command::output()` 直调收集面

场景: 正常路径零回归
  测试:
    过滤: test_local_direct_stderr_combined
    层级: 集成
  当 正常命令（既有场景 `test_local_direct_stderr_combined`、`test_shell_infinite_output_truncated`、
      `test_core_gate_routes_through_sandbox` 原样通过）
  那么 输出语义不变（仅超限行为新增）

<!-- lint-ack: verification-metadata-suggestion — cap 截断由命令夹具计算验证，无需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按收集面维度平铺 -->
