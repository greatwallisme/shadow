---
kind: requirement
id: REQ-SHADOW-016-SERVE
title: "远程控制 serve WS 面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

远程控制（REQ-SHADOW-016）按 capability 归属拆分的 serve 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-016-SERVE] shadow MUST 提供 `shadow serve` 暴露 WS/JSON 服务；serve 会话与本地模式同一控制语义。

## Scenarios

Scenario: WS 驱动回合
  Given 一个 serve 会话
  When 客户端经 WS 发送提示
  Then 服务端驱动真实 agent 回合（输出会话事件）

## Dependencies

- REQ-SHADOW-016

## Source Trace

- REQ-SHADOW-016 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-server.spec.md

## Open Questions

None.
