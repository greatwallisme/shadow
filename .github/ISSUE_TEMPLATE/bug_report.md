---
name: 缺陷报告
about: 报告 shadow 的行为异常（崩溃、显示错乱、错误拒绝、产物异常等）
labels:
  - bug
---

<!-- 提交前请先检索已有 issue，避免重复。运行时文案与日志请脱敏（api key、会话内容、个人信息路径）。 -->

## 环境信息

- shadow 版本 / commit：
- 构建方式：`cargo build` / musl 静态二进制 / 其他：
- 操作系统与版本：（linux / macOS / windows 三选一并给版本号）
- 终端与 shell：（TUI 问题必填，例如 Windows Terminal + Git Bash、iTerm2、tmux、SSH 会话）
- 涉及 crate（初判，不确定可留空）：

## 复现步骤

<!-- 最小化复现优先；从干净目录出发，列出精确的命令与输入。 -->

1.
2.
3.

## 期望行为

## 实际行为

<!-- TUI 显示类问题强烈建议附截图或终端复现（ascinema 录像尤佳）；
     崩溃类问题附 `shadow` 退出码与 crash bundle 路径。 -->

## 日志与现场

<!-- 可附 `.shadow/debug/logs/` 对应时段片段（注意 `[debug]` 默认关闭，
     复现前可在配置中打开并说明级别），或 incident bundle 输出。 -->

```

```

## 补充信息

<!-- 版本回退对比（最近一次正常工作的版本）、疑似触发条件、相关配置片段（脱敏）。 -->
