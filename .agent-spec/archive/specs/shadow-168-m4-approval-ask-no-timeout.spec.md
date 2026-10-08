spec: task
name: "shadow-168-m4-approval-ask-no-timeout"
inherits: project
tags: [m4, review-fix, core, orchestrator, approval, done]
depends:
  - shadow-153-m4-permission-ask-approval-gate
estimate: 0.5d
---

## 意图

处置用户实测 finding（2026-08-25 findings.md「TUI界面新问题」第四条）：ask 模式
下 Permission ask 有超时设定，开发者未注意即超时执行失败——并质问是否参考过
claude code/codex/pi。排查结论：**spec 153 自己已定「审批门无自动超时（等待
用户不限时）」，但实现违反该决策**——`orchestrator.rs run_one` 以
`tokio::time::timeout(ctx.timeout=30s, tool.run(...))` 包住整个工具 future，而
审批挂起（`approve_or_cancelled`）发生在 tool.run 内部，30 秒一到整个 future
被 drop、ask 以 `tool timed out` 失败。参考机制核实（三家源码取证）：
codex TUI approval keymap `y`=approve/`a`=approve_for_session/`p`=
approve_for_prefix/`d`=deny/`Esc`/`n`=decline（keymap.rs:1335-1339），
无超时等用户；claude-code dedicated `permission` package 的 PermissionPrompt
Select + `Esc to cancel`，无超时；pi 内置工具无审批门（直跑），唯一
`ui.confirm` 超时是调用方可选参数。**三家均无「审批等待自动失败」设计。**

## 已定决策

- ask 挂起豁免 per-call 超时：agent 把本轮 ask 标记的 call_id 集
  （`asked_calls`，emit_permission_events 判 Ask 的调用）传入
  `orchestrator.execute_asked`；run_one 对命中集的调用**跳过**
  `tokio::time::timeout(ctx.timeout, ...)` 包装——审批等待不限时（153 决策
  兑现），ask 链路的时序不再受执行预算截杀
<!-- lint-ack: decision-coverage — 由挂起撑过预算场景覆盖 -->
- 执行仍受限：豁免的只是外层包装；bash 命令执行仍由工具内部 deadline 真实
  约束（local_shell 的 drain_deadline 锚定、sandbox exec 的 ctx.timeout）、
  ssh 由 EXEC_TIMEOUT 约束——「审批等人不限时、命令执行照旧限时」两不误
<!-- lint-ack: observable-decision-coverage — 由未标记慢工具照旧超时场景覆盖 -->
- 非 ask 的 Cancel 工具零变化：未命中集的慢工具照旧 30s 超时回填
  `tool timed out`（038/067 面不动）；Block 工具照旧不套超时
- `execute` 保留原签名（空集委托 `execute_asked`），既有调用点与测试零改动
<!-- lint-ack: decision-coverage — 由 execute 原签名委托空集场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/tools/orchestrator.rs
- crates/shadow-core/src/agent/mod.rs（execute_asked 接线与 asked_calls 记录）

### 禁止做
- 不改 `DEFAULT_EXEC_TIMEOUT` 常量与语义（非 ask 路径预算不动）
- 不给审批门引入任何超时/倒计时 UI（三家参考均无此设计）
- 不改 Block 工具的无超时路径与 panic 守卫结构
- 不动 approve_or_cancelled 的取消竞速语义（153 取消面不动）

## 完成条件

### Rule: ask-timeout-exempt — ask 挂起豁免执行预算

场景: ask 挂起撑过执行预算（critical）
  标签: critical
  测试:
    过滤: test_ask_park_outlives_the_exec_timeout
    层级: 单元
  假设 一个永不裁决的审批门挂起中、ctx.timeout 压到 50ms
  当 回合运行 400ms
  那么 回合仍挂起（未失败）且事件流无 `tool timed out` 回填

场景: 豁免按 ask 标记键控
  测试:
    过滤: test_ask_gated_call_is_exempt_from_per_call_timeout
    层级: 单元
  假设 同一慢 Cancel 工具、ctx.timeout=10ms
  当 命中 ask 集的调用与未命中的调用分别执行
  那么 前者返回真实结果（60ms 慢工具存活）、后者照旧超时回填

场景: execute 原签名零改动委托空集
  测试:
    过滤: test_block_vs_cancel_behavior_difference
    层级: 单元
  假设 既有 `execute` 调用点（无 ask 集参数，原签名）
  当 经 `execute` 执行 Block 与 Cancel 慢工具
  那么 既有调用点零改动即行为与既往一致（Block 真实结果、Cancel 超时回填），
  空 ask 集委托 `execute_asked` 不改变非 ask 路径

## 排除范围

- 审批等待的 UI 呈现（倒计时/提醒）——三家均无，不发明
- provider idle 超时与整轮超时的既有权威（091/038 面不动）
