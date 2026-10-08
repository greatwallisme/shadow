---
kind: requirement
id: REQ-SHADOW-033-TUI
title: "排队输入与转向注入 TUI 排队区呈现面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

排队输入与转向注入（REQ-SHADOW-033）按 capability 归属拆分的 TUI 呈现面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-033-TUI] 排队输入 MUST 在 TUI 可见（显示排队条数），回合结束后按序投递。

## Scenarios

Scenario: 排队区可见
  Given 排队区非空
  When TUI 渲染
  Then 排队条数在界面可见（输出渲染行）

## Dependencies

- REQ-SHADOW-033

## Source Trace

- REQ-SHADOW-033 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-tui.spec.md

## Open Questions

None.
