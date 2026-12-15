# 后台任务输出截断与事件丢失在 TUI 中不可见

## 环境信息

- shadow 版本 / commit：master `85e97d5e`
- 涉及 crate：shadow-cli（interactive/turn_feed）、shadow-core（agent 事件）、shadow-tui（渲染）

## 复现步骤

1. 后台委派一个输出超过 64 KiB 的命令（如 `yes | head -c 200k`）。
2. 观察时间线上该任务卡片的输出呈现。

## 期望行为

输出被截断或事件被丢弃时，TUI 时间线给出显式、持久的提示：「输出已达 64 KiB 上限」「事件流丢失 N 条」，让用户知道少在哪、为什么少。

## 实际行为

截断标记与丢帧计数在事件层都存在，但 TUI 呈现不显眼，用户感知是「输出莫名其妙少了」：

- 子进程输出 64 KiB 帽 + cap 标记：`shadow-protocol/src/event.rs:15,23,32`；`shadow-core/src/builtin/mod.rs:517-635`
- 委派报告 8000/1000 token 帽 + `[subagent report truncated]` 标记：`shadow-core/src/subagent/mod.rs:37,49,58`（应用点 2046-2057）
- hook 输出尾帽 4 KiB：`shadow-hooks/src/runner.rs:319,347-364`
- 事件总线 256 槽 broadcast，慢消费者 Lagged 丢事件（长委派 reasoning 流反复溢出）：`shadow-core/src/agent/events.rs:154`、`agent/mod.rs:846-848`；CLI 侧已有丢帧计数（`shadow-cli/src/interactive/turn_feed.rs:954-958`）但未上浮为用户可见提示

## 修复方案

把已有的截断标记与 Lagged 计数上浮为时间线级的持久提示（非折叠卡内小字）：截断处渲染上限标记行；`Lagged` 计数在时间线状态栏或任务卡头显示「事件流丢失 N 条」。纯渲染与提示层改动，不动上限值、不动总线容量、不触碰缓存前缀。

## 补充

上限值本身（64 KiB / 8000 token / 256 槽）维持现状，不在本 issue 范围。
