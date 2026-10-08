spec: task
name: "shadow-145-m4-terminal-hangup-lifecycle"
inherits: project
tags: [m4, review-fix, tui, lifecycle, done]
depends: [shadow-009-cli-modes, shadow-131-m4-tui-visual-overhaul]
estimate: 0.5d
---
## 意图

处置用户报告的孤儿进程堆积（2026-08-23：94 个 `/target/debug/shadow` 幸存者自 8-21 起
累积，PPID=1 会话首领、stdin 挂在已删除的 pts 上 futex 永眠）。根因是同一缺陷面的两半：
（a）PTY e2e harness 只 kill 直接子进程 `script`，其孙进程 `shadow` 本体存活并被 init 收养，
每次跑测试泄漏一个；（b）产品侧空闲主循环只等输入通道 `rx.recv()`（单次最长 1 小时），
从不消费 SIGHUP/SIGINT/SIGTERM 翻转的 shutdown watch——信号已被捕获、watch 已翻转、
无人观测，终端死亡后进程永生。本合约类级修复「终端挂断生命周期」：挂断必退、收割必达孙进程。

## 已定决策

- 空闲主循环挂接信号面：`event_loop` 的空闲等待改为 `tokio::select!` 并联
  `shutdown_rx.changed()`，进入循环前先 `borrow()` 检查先行信号——任何时刻翻转都即刻退出，
  不再依赖「恰好有按键事件才走到检查点」（contract 050 的完整落地）
<!-- lint-ack: decision-coverage — 由 hangup-exits-idle-tui 规则行为场景覆盖 -->
- 输入读取器自证终端生死（unix）：阻塞读取任务直接 `libc::poll` tty——crossterm 的 poll 对
  POLLHUP 装聋作哑，master 关闭后该任务被观测为永久空转，tokio runtime shutdown 因等待
  存活 blocking 任务而死锁；POLLHUP/POLLERR/POLLNVAL 或 poll/read 失败即翻转同一
  shutdown watch 并退出（实证：内核在 master 关闭时并不向 shadow 递送 SIGHUP，
  读取器是唯一可靠的挂断观察者）
<!-- lint-ack: decision-coverage — 同上行为场景覆盖（其断言即读取器翻转后的整体退出） -->
- PTY 测试 harness 以进程组为单位收割：spawn 加 `.process_group(0)`，Drop 先
  `libc::killpg(pgid, SIGKILL)` 再 `child.kill()/wait()`——组 id 即直接子进程 pid，
  一发组杀同时命中 `script` 与其孙进程 `shadow`
<!-- lint-ack: decision-coverage — 由 group-reap-harness 规则结构守卫覆盖 -->
- 行为验证走真实复现路径：只杀 `script`（模拟旧泄漏形态），断言 `shadow` 在时限内自行退出；
  结构守卫钉死 `process_group(0)` 与 `killpg` 两符号防同形改写回退

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs（event_loop 空闲分支 select 接线 + 输入读取器的
  直查 tty 与挂断翻转）
- crates/shadow-cli/tests/pty_e2e.rs（进程组 spawn/收割 + 新行为与结构守卫测试）
- crates/shadow-cli/Cargo.toml（dependencies 增 libc：读取器 poll 与 e2e 组杀共用）

### 禁止做
- 不改变 turn 进行中的既有取消语义（605/729 行的 select 分支不动）
- 不改变 quit/Ctrl-C/Esc 的键位语义（131/132 面不动）
- 不引入除 libc 外的新依赖

## 完成条件

### Rule: hangup-exits-idle-tui — 挂断即退

<!-- lint-ack: error-path — 本合约的挂断/收割场景本身即失败路径（终端死亡、组杀），matcher 未识别 -->
场景: PTY master 死亡后空闲 TUI 自行退出（critical）
  标签: critical
  测试:
    过滤: test_pty_hangup_exits_idle_tui
    层级: 集成
  假设 经 `script` 在伪终端中启动真实 `shadow` 二进制并完成启动
  当 仅对 `script` 发 SIGKILL（不触碰 `shadow` 进程本身）
  那么 `shadow` 进程在 15 秒内自行消失（内核 SIGHUP → shutdown watch → 空闲循环退出）

### Rule: group-reap-harness — 进程组收割

场景: harness 收割覆盖孙进程（critical）
  标签: critical
  测试:
    过滤: test_pty_harness_kills_whole_group
    层级: 集成
  当 对 pty_e2e 源做结构检查
  那么 spawn 带 `.process_group(0)` 且 Drop 路径先 `killpg(SIGKILL)` 后 `child.wait()`

场景: 既有 PTY 交互端到端零回归
  测试:
    过滤: test_pty_e2e_session_scripted_keys
    层级: 集成
  假设 131 固有的脚本化按键端到端场景
  当 全量执行
  那么 原样通过（进程组改造不破坏渲染与交互断言）

## 排除范围

- 非 PTY 入口（rpc / serve / run）的信号语义（各自已有 EOF/watch 面）
- bash 工具子进程的截止时间纪律（合约 133 承载，不重叠）
