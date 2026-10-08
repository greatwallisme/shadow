---
kind: requirement
id: REQ-SHADOW-002-CORE
title: "CLI 三模式 共享核心面"
liveness: auto
status: accepted
tags: [functional, cli, core]
---

## Problem

CLI 三模式（REQ-SHADOW-002）按 capability 归属拆分的共享核心面：三模式共用同一
agent 核心与类型化事件流的保证落在 shadow-core。父需求保留条款与溯源，
本需求承载共享核心面验收场景；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-002-CORE] 三种模式 MUST 共享同一 agent 核心与类型化事件流。

## Scenarios

Scenario: 三种模式驱动同一核心
  Given 同一会话状态
  When 分别以 TUI、run --json、rpc 三种方式发起同一请求
  Then 三种模式输出一致的事件序列（turn_started / tool_call / text_delta）

## Dependencies

- REQ-SHADOW-002

## Source Trace

- REQ-SHADOW-002 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-core.spec.md

## Open Questions

None.
