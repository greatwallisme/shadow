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

## Requirements

[REQ-SHADOW-047-TUI] shadow-tui MUST 在 UiStats 承载可选资源读数字段（rss_bytes/cpu_milli_pct），由 interactive 快照注入；[diagnostics].tui_footer=true（默认 false，opt-in）且数据可用时 footer 渲染 RSS/CPU 段；关闭时 footer 与 047 前逐字节一致，数据缺失 MUST 静默降级不渲染占位。

[REQ-SHADOW-047-TUI] /status 面板 MUST 增列资源段（当前 RSS/CPU、loop lag、最近告警）；渲染 MUST 遵循变化才重绘纪律，不引入额外 tick 或事件词汇。

## Scenarios

Scenario: footer 资源读数渲染
  Given UiStats 注入 rss_bytes 与 cpu_milli_pct
  When 渲染 footer
  Then 出现 RSS/CPU 段

Scenario: 默认关闭不重排
  Given tui_footer 为默认值且采样数据已就绪
  When 渲染 footer
  Then 无资源段且版面与 047 前逐字节一致

Scenario: 数据缺失降级
  Given UiStats 资源字段为 None
  When 渲染 footer
  Then 无资源段且布局不破

Scenario: /status 面板资源段
  Given 采样快照可用
  When 打开 /status 面板
  Then 面板含资源段（RSS/CPU/loop lag/告警）

## Dependencies

- REQ-SHADOW-047

## Source Trace

- REQ-SHADOW-047 分层拆分（2026-10-21 观测性战役）
- specs/capabilities/shadow-tui.spec.md

## Open Questions

None.
