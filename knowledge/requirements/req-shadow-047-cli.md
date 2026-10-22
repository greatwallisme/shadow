---
kind: requirement
id: REQ-SHADOW-047-CLI
title: "运行时观测与诊断 CLI 面"
liveness: auto
status: accepted
tags: [observability, cli]
---

## Problem

REQ-SHADOW-047 的 CLI 面：日志 subscriber 接线、进程级采样/检测器装配、SIGUSR2 手动
转储、`shadow stats` 查看器、`shadow doctor` incidents 节、可选 pprof 构建特性。
父需求保留条款与溯源，本需求承载 CLI 面验收场景。

## Requirements

[REQ-SHADOW-047-CLI] shadow-cli MUST 在 main 早期接线 tracing subscriber：日志写 `<HOME>/.shadow/diagnostics/logs/` 滚动文件（按日轮转、有界保留），级别取 [diagnostics].log_level；SHADOW_LOG 环境变量显式设置时覆盖级别并加 stderr 输出；interactive 模式 MUST NOT 向终端写日志。

[REQ-SHADOW-047-CLI] shadow-cli MUST 在各模式（interactive/run/rpc/serve）装配进程级采样器与检测器单例；检测判定时 MUST 自动写 incident bundle。

> **2026-10-21 运营决策取代**：本条原「MUST 向会话事件流发 `EventKind::ResourceAlert`」已撤销。
> 告警是 harness 自观测，不入会话：`AlertRecord` 只落诊断日志、incident bundle 与宿主 TUI notice
> （`note_resource_alert`），故会话重放看不到告警。`EventKind::ResourceAlert` 仅作为旧会话可读的
> wire 变体保留，代码中已无任何构造点。依据与实现见 `crates/shadow-diag/CLAUDE.md` 边界节。
> 取代场景（告警落盘 + TUI notice）由 `specs/capabilities/shadow-diag.spec.md` 承载。

[REQ-SHADOW-047-CLI] shadow-cli MUST 在 Unix 安装 SIGUSR2 处理器：收到信号即写 incident bundle（原因 manual）；Windows MUST 编译通过且该机制降级为空操作。

[REQ-SHADOW-047-CLI] shadow-cli MUST 提供 `shadow stats [--last N] [--session <id>]`：读 metrics JSONL 渲染资源摘要（RSS/CPU 均值与峰值、最热线程、告警计数）；无数据时给出可读空态。`shadow doctor` MUST 增列最近 incidents（时间/原因/路径）。新子命令 MUST 注册进 shadow-contract CLI 冻结面（快照 bump）。

[REQ-SHADOW-047-CLI] shadow-cli MAY 提供 build-time feature `profiling`（默认关、仅 Linux gnu）：启用且 SHADOW_PPROF=1 时 SIGUSR2 附加约 10 秒 CPU profile 火焰图至 incident；默认构建 MUST NOT 链入 pprof。

## Scenarios

Scenario: 日志文件创建与级别纪律
  Given SHADOW_LOG=debug
  When 运行任意子命令
  Then 日志目录下出现滚动文件且含 debug 级行；未设置时文件只有 warn 及以上

Scenario: interactive 不占屏
  Given interactive 模式
  When 默认配置运行
  Then 终端输出无日志行（仅写文件）

Scenario: SIGUSR2 触发 incident
  Given Unix 上一个运行中的 shadow 进程
  When 发送 SIGUSR2
  Then incidents 目录出现 manual 原因 bundle

Scenario: shadow stats 渲染摘要
  Given 存在 metrics JSONL 文件
  When 执行 `shadow stats`
  Then 输出 RSS/CPU 摘要与告警计数

Scenario: shadow stats 空态
  Given 无任何 metrics 文件
  When 执行 `shadow stats`
  Then 输出可读空态且退出码 0

Scenario: doctor 列出 incidents
  Given incidents 目录有历史 bundle
  When 执行 `shadow doctor`
  Then 输出含最近 incidents 列表节

Scenario: profiling 默认不链入
  Given 默认特性构建
  When 检查二进制/构建图
  Then pprof 依赖不在其中

## Dependencies

- REQ-SHADOW-047

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- specs/capabilities/shadow-cli.spec.md
- crates/shadow-tui/CLAUDE.md：tmux+stderr 调试法（本需求使其成为正式机制而非土法）

## Open Questions

None.
