---
kind: requirement
id: REQ-SHADOW-043-AUDIT
title: "Lua hook 执行的审计投影族面（shadow-audit 面）"
liveness: auto
status: accepted
tags: [functional, audit, hooks]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的审计面：hook 执行记录新增 kind 标签 `lua`
后，审计投影的 hook 族表必须收录该标签——否则 Lua hook 执行落审计时被归为未知形
态或漏投影（25 族行为见证守卫会红，按设计扩表）。

## Requirements

[REQ-SHADOW-043-AUDIT] 审计投影 MUST 将 kind 为 `lua` 的 hook 执行归入 hook 族投
影（脱敏与字段面与其余 hook kind 同规则）；族表行为见证 MUST 收录 `lua` 形态。

## Scenarios

Scenario: lua kind 投影入 hook 族
  测试:
    过滤: test_audit_hooks_lua_kind_projected
    层级: 单元
  假设 一条 hook 执行记录 kind 为 `lua`
  当 投影
  Then 落 hook 族且字段面与 command kind 同规则（输出：投影记录）

Scenario: 族表行为见证收录 lua
  测试:
    过滤: test_audit_hook_families_witness_lua_kind
    层级: 单元
  假设 族表行为见证全集
  当 对账
  Then 见证含 `lua` 形态条目（输出：族表清单）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- 审计 25 族行为见证双守卫（批 4c1 audit N-1）；kind 标签单源=shadow-hooks event.rs
- REQ-SHADOW-043-HOOKS 的 `lua` kind 标签

## Open Questions

None.
