spec: task
name: "shadow-011-tui-env-adaptation"
inherits: project
tags: [m1, tui, terminal, done]
depends: [shadow-010-tui-framework, shadow-003-session-persistence]
estimate: 4d
satisfies: [REQ-SHADOW-009]
---
## 意图

保证 TUI 在各种真实终端环境中可预期运行或降级：管道 / SSH / tmux / 窄终端 / Windows。
绝不把 TUI 渲染进非 TTY 流，绝不在退出时残留终端状态。

## 已定决策

- TTY 检测：stdin/stdout 用 `IsTerminal`，非终端自动降级 headless 或提示
- 交互输出走 `stderr`，stdout 保留数据 [2026-10-06 批4a TU-2 归真] 语义
  面=非 JSON 模式会话（run/rpc headless）：数据走 stdout、进度/诊断走
  stderr；TUI 交互面渲染主屏（备援屏独占 stdout），诊断经 err_out 分流。
  生产零消费者的 OutputRouter 死面退役，场景改绑生产面判别
  `test_run_debug_stderr_output`；降级面（非 tty/TERM=dumb）另钉
  `test_interactive_degrade_goes_to_stderr_without_ansi`（stdout 空、
  stderr 携降级提示、零 ANSI——评审 A4 补被退役单测盖过的真缺口）。
- `TERM=dumb` 或空 → 纯文本降级禁用 ANSI
- `NO_COLOR` → 全局禁用颜色
- 颜色协商：`COLORTERM=truecolor` → truecolor；`TERM=xterm-256color/tmux/screen` → 256；否则 16/无
- 备用屏幕与 bracketed paste 协商；退出恢复 raw mode
- SSH 断开（`SIGHUP`）干净退出 + 会话已持久化可 `--resume`
- tmux/screen 嵌套尊重外层状态；`SIGWINCH` 重布局
- stdin EOF 干净退出，不崩溃、不留坏状态

## 边界

### 允许修改
- crates/shadow-tui/src/env/**

### 禁止做
- 不在非 TTY 流中渲染 TUI
- 不在退出时残留 raw mode / 备用屏幕
- 不做「自杀式」全屏抢占嵌套终端

## 完成条件

### Rule: mode-routing — 模式路由

场景: 非 TTY 管道降级
  测试:
    过滤: test_non_tty_headless_fallback
    层级: 集成
  假设 stdout 为非终端（管道/CI）
  当 启动 `shadow`
  那么 不渲染 TUI，进入 headless 语义或输出明确提示

场景: TERM=dumb 降级
  测试:
    过滤: test_term_dumb_degrade
    层级: 集成
  假设 `TERM=dumb`
  当 启动
  那么 纯文本降级且不输出 ANSI 转义

场景: 交互输出走 stderr
  测试:
    过滤: test_run_debug_stderr_output
    层级: 集成
  假设 一次非 JSON 模式的会话
  当 捕获 `stderr` 与 stdout
  那么 stdout 不含交互文本且进度输出走 `stderr`

场景: NO_COLOR 禁用颜色
  测试:
    过滤: test_no_color_disables_color
    层级: 集成
  假设 `NO_COLOR` 已设置
  当 渲染
  那么 输出不含颜色转义序列

场景: 颜色协商
  测试:
    过滤: test_color_capability_negotiation
    层级: 集成
  假设 `COLORTERM=truecolor`
  当 协商颜色能力
  那么 使用 truecolor；`TERM=xterm-256color` 时回退到 256 色

### Rule: env-robustness — 环境鲁棒性

场景: SSH 断开干净退出（2026-10-04 TU-1 修订：改绑生产汇流路径）
  测试:
    过滤: test_hangup_paths_converge_on_shutdown_watch
    层级: 集成
  假设 会话运行中收到 `SIGHUP`（或 tty 撕裂/读线程死亡）
  当 退出清理
  那么 全部挂断源汇流同一 shutdown watch 且循环即时观察到
    （终端恢复与会话持久化由 050 退出面负责）

场景: tmux 分离重附
  测试:
    过滤: test_tmux_detach_reattach
    层级: 集成
  假设 tmux 内运行且发生分离
  当 收到 `SIGWINCH` 并重附
  那么 重绘正常且不丢失内容

场景: stdin EOF 干净退出（2026-10-04 TU-1 修订：挂断同路）
  测试:
    过滤: test_hangup_paths_converge_on_shutdown_watch
    层级: 集成
  假设 stdin 关闭（管道结束/Ctrl-D 撕裂 tty）
  当 看门狗翻转 shutdown watch
  那么 交互循环即时退出且不留坏状态（同 SIGHUP 汇流面）

场景: 退出恢复 raw mode
  测试:
    过滤: test_exit_restores_raw_mode
    层级: 集成
  假设 强制退出（panic/SIGTERM）
  当 清理
  那么 终端不残留 raw mode 与备用屏幕

场景: Crossterm 后端 ANSI 字节流
  测试:
    过滤: test_crossterm_backend_ansi_stream
    层级: 单元
  假设 真实 crossterm 后端与进程内字节缓冲
  当 渲染一帧并读回字节流
  那么 字节流含 ANSI 转义与关键文本（渲染管线正确）
    （[011 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「PTY 端到端渲染、层级: 集成」
    以进程内 backend 字节缓冲冒充——真 PTY+spawn 真实二进制面=
    `test_pty_e2e_session_scripted_keys`（shadow-cli tests/pty_e2e.rs，131 绑定），
    本场景归真为后端字节流单元钉）
