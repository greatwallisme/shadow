---
kind: requirement
id: REQ-SHADOW-016-AUDIT
title: "远程控制 审计投影面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

远程控制（REQ-SHADOW-016）按 capability 归属拆分的审计面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-016-AUDIT] shadow MUST 提供基础审计日志（复用会话 JSONL，投影为脱敏审计记录，可导出）。

## Scenarios

Scenario: 审计投影脱敏
  Given 一个含敏感键的会话 JSONL
  When 投影为审计记录
  Then 敏感键被脱敏且结构面完整（输出审计记录）

## Dependencies

- REQ-SHADOW-016

## Source Trace

- REQ-SHADOW-016 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-audit.spec.md

## Open Questions

None.
