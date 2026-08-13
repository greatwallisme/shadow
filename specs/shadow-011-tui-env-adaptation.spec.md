spec: task
name: "shadow-011-tui-env-adaptation"
inherits: project
tags: [m1, tui, terminal]
depends: [shadow-010-tui-framework, shadow-003-session-persistence]
estimate: 4d
satisfies: [REQ-SHADOW-009]
---
## 意图

保证 TUI 在各种真实终端环境中可预期运行或降级：管道 / SSH / tmux / 窄终端 / Windows。
绝不把 TUI 渲染进非 TTY 流，绝不在退出时残留终端状态。

## 已定决策

- TTY 检测：stdin/stdout 用 `IsTerminal`，非终端自动降级 headless 或提示
- 交互输出走 `stderr`，stdout 保留数据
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
    过滤: test_interactive_output_on_stderr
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

场景: SSH 断开干净退出
  测试:
    过滤: test_ssh_sighup_clean_exit
    层级: 集成
  假设 会话运行中收到 `SIGHUP`
  当 退出清理
  那么 终端恢复原始模式且会话已持久化可 `--resume`

场景: tmux 分离重附
  测试:
    过滤: test_tmux_detach_reattach
    层级: 集成
  假设 tmux 内运行且发生分离
  当 收到 `SIGWINCH` 并重附
  那么 重绘正常且不丢失内容

场景: stdin EOF 干净退出
  测试:
    过滤: test_stdin_eof_clean_exit
    层级: 集成
  假设 stdin 关闭（管道结束/Ctrl-D）
  当 处理 EOF
  那么 会话暂停或干净退出，不留坏状态

场景: 退出恢复 raw mode
  测试:
    过滤: test_exit_restores_raw_mode
    层级: 集成
  假设 强制退出（panic/SIGTERM）
  当 清理
  那么 终端不残留 raw mode 与备用屏幕

场景: PTY 端到端渲染
  测试:
    过滤: test_pty_end_to_end_render
    层级: 集成
  假设 PTY 环境 spawn 真实二进制
  当 喂按键并抓取 ANSI 字节流
  那么 断言关键输出序列且渲染管线正确
