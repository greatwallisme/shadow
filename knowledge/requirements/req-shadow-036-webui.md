---
kind: requirement
id: REQ-SHADOW-036-WEBUI
title: "shell cwd 重置告知面 WebUI 时间线消费面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

shell cwd 重置告知面（REQ-SHADOW-036）按 capability 归属拆分的 WebUI 消费面：时间线此前不渲染 tool_result，本面新增最小呈现臂并消费结构化 notice 字段。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-036-WEBUI] WebUI 时间线 MUST 渲染 `tool_result` 事件（工具名与成败态），携带 notice 时 MUST 渲染且只渲染一行 cwd 重置提示；无 notice MUST NOT 渲染提示行。

## Scenarios

Scenario: notice 渲染
  Given 时间线收到携带 cwd_reset notice 的 tool_result 事件
  When 时间线渲染
  Then 工具结果行可见且 cwd 重置提示行恰一次

Scenario: 无 notice 不渲染
  Given 时间线收到无 notice 的 tool_result 事件
  When 时间线渲染
  Then 不出现 cwd 重置提示行

## Dependencies

- REQ-SHADOW-036

## Source Trace

- 父需求 REQ-SHADOW-036 分层拆分（2026-10-10，plan gate multiple-specs 治理，033 先例）
- specs/capabilities/shadow-webui.spec.md: tool-result-notice-row

## Open Questions

None.
