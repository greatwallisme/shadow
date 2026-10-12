---
kind: requirement
id: REQ-SHADOW-041-AUDIT
title: "HookRewake 事件的审计投影族面"
liveness: auto
status: accepted
tags: [functional, audit, hooks]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的审计面：新事件不入投影族则审计记录缺一行类型，
双守卫（结构扫描⊆行为集 + 逐族非空/脱敏/往返）也不覆盖。父需求保留条款与溯源；满足
面恰好一份 capability。

## Requirements

[REQ-SHADOW-041-AUDIT] 会话 JSONL 的 `HookRewake` 事件 MUST 投影为脱敏审计记录（族表
24→25），`output` 字段 MUST 过脱敏单源；族表双守卫 MUST 覆盖新族（结构扫描⊆行为集 +
逐族非空/脱敏/往返）。

## Scenarios

Scenario: HookRewake 投影族落审计
  测试:
    过滤: test_audit_hook_rewake_family_projected
    层级: 集成
  假设 会话 JSONL 含 blocking 与非 blocking 两条 HookRewake 事件且 output 含敏感键
  当 投影为审计记录
  Then 两事件各得一条记录、output 已脱敏且往返成立（输出：审计记录类型与脱敏后 output）

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-audit/src/lib.rs（投影族表）、crates/shadow-audit/tests/audit.rs（双守卫）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md §4.8

## Open Questions

None.
