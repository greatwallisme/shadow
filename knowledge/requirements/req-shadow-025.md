---
kind: requirement
id: REQ-SHADOW-025
title: "推理控制"
liveness: auto
status: accepted
tags: [functional, inference-control]
---

## Problem

分层控制推理深度与成本：Effort 四档、Fast Mode、Thinking，且与缓存键、门闩纪律联动，不静默破缓存。

## Requirements

[REQ-SHADOW-025] shadow MUST 提供 Effort 四档（low/medium/high/max），多级优先级（CLI > 配置 > provider 默认）并映射到 provider 推理参数。

[REQ-SHADOW-025] 快速模式与 Thinking 配置变更 MUST 遵循门闩纪律，不静默破缓存。

## Scenarios

Scenario: Effort 映射
  Given 配置 Effort 为 high
  When 发起请求
  Then provider 请求输出携带对应推理参数且 CLI 优先于配置

Scenario: 门闩纪律
  Given 会话内切换 Fast Mode
  When 检查请求字节
  Then 变更遵循门闩纪律且破缓存归因可诊断（输出归因信息）

## Dependencies

- REQ-SHADOW-007

## Source Trace

- doc/prd.md#section-6.10: 推理控制
- doc/prd.md#section-4.2: claude-code effort/fast/thinking
- doc/prd.md#section-7.1: 门闩纪律

## Open Questions

None.
