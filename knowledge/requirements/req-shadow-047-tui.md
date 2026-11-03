---
kind: requirement
id: REQ-SHADOW-047-TUI
title: "运行时观测与诊断 TUI 面"
liveness: auto
status: accepted
tags: [observability, tui]
---

## Problem

REQ-SHADOW-047 的 TUI 面：资源读数的实时可见性。TUI 只渲染不决策；状态栏数据走
core 快照句柄注入（合约 131 口径），不发明协议事件。父需求保留条款与溯源，本需求
承载 TUI 面验收场景。

> **2026-11-03 取代**：`[diagnostics] tui_footer` 已退役（键本身报错并指向替代面）。
> footer 的资源读数固定关闭——窄屏下它会把 footer 折成两行，且读数已在 `/debug` 面板
> 常驻；`/status` 成为 `/debug` 的别名，交付同一张卡。

## Requirements

[REQ-SHADOW-047-TUI] shadow-tui MUST 在 UiStats 承载可选资源读数字段（rss_bytes/cpu_milli_pct），由 interactive 快照注入。footer MUST NOT 渲染资源段（`tui_footer` 退役），footer 版面 MUST 与 047 前逐字节一致；数据缺失 MUST 静默降级不渲染占位。

[REQ-SHADOW-047-TUI] `/debug` 面板（`/status` 为别名）MUST 增列资源段（当前 RSS/CPU、loop lag、最近告警）、技能段与钩子执行段，并在有界预算内追加事件日志尾部；渲染 MUST 遵循变化才重绘纪律，不引入额外 tick 或事件词汇。调试事件 MUST NOT 渲染成时间线块（`EventKind::DebugTrace` 在时间线上是 no-op，调试行只落项目事件日志与 `/debug` 面板）。

## Scenarios

Scenario: footer 不重排
  Given UiStats 注入 rss_bytes 与 cpu_milli_pct
  When 渲染 footer
  Then 无资源段且版面与 047 前逐字节一致

Scenario: 数据缺失降级
  Given UiStats 资源字段为 None
  When 渲染
  Then 无资源段且布局不破

Scenario: /debug 面板分段
  Given 采样快照可用且本次会话有调试行
  When 打开 /debug（或 /status）
  Then 面板含资源段（RSS/CPU/loop lag/告警）、技能段、钩子执行段与事件日志尾部，且各段有界

Scenario: 调试行不进时间线
  Given 一条 `EventKind::DebugTrace` 事件
  When 折叠进 TUI 时间线
  Then 不产生任何时间线块

## Dependencies

- REQ-SHADOW-047
- REQ-SHADOW-DEBUG

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- 2026-11-03 debug 面重建：`tui_footer` 退役、`/debug` 面板吸收 `/status`（REQ-SHADOW-DEBUG）
- specs/generated/shadow-tui.spec.md

## Open Questions

None.
