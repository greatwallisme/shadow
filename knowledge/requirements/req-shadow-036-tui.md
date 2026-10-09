---
kind: requirement
id: REQ-SHADOW-036-TUI
title: "shell cwd 重置告知面 TUI 结果卡呈现面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

shell cwd 重置告知面（REQ-SHADOW-036）按 capability 归属拆分的 TUI 呈现面：bash 结果卡消费结构化 notice 字段，保证提示行在每一个折叠层可见（含 33+ 行仅摘要层与 Spilled 层）。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-036-TUI] bash 结果卡 MUST 消费 `tool_result` 事件的结构化 notice 字段，在每一个折叠层（含仅摘要层与 Spilled 层）渲染且只渲染一行 cwd 重置提示；无 notice 的结果卡 MUST NOT 渲染提示行。

## Scenarios

Scenario: 长输出折叠层可见
  Given 一条携带 cwd_reset notice 的 40 行 bash 输出
  When 结果卡折叠态渲染
  Then 提示行在行集可见且恰一次

Scenario: Spilled 层可见
  Given 一条溢出落盘（Spilled）且携带 notice 的结果
  When 结果卡折叠态渲染
  Then 溢出摘要行之外提示行可见

Scenario: 无 notice 不渲染
  Given 一条无 notice 的 bash 结果
  When 结果卡渲染
  Then 行集不含 cwd 重置提示行

## Dependencies

- REQ-SHADOW-036

## Source Trace

- 父需求 REQ-SHADOW-036 分层拆分（2026-10-10，plan gate multiple-specs 治理，033 先例）
- specs/capabilities/shadow-tui.spec.md: bash-cwd-reset-notice-row

## Open Questions

None.
