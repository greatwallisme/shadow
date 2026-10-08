---
kind: requirement
id: REQ-SHADOW-010-POLICY
title: "权限模型 决策层"
liveness: auto
status: accepted
tags: [functional, security]
---

## Problem

权限与安全模型（REQ-SHADOW-010）按 capability 归属拆分的决策层：显式规则、启发式分类与
审批策略落在 shadow-execpolicy。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-010-POLICY] shadow MUST 提供三层权限模型中的显式规则层、启发式分类层与审批策略层。

[REQ-SHADOW-010-POLICY] 未授权危险操作 MUST 被拦截。

## Scenarios

Scenario: 危险命令被拦截
  Given 一条未授权的危险命令
  When 工具执行前经过权限管线
  Then 操作被拦截（拒绝执行）且产生审批请求（输出拦截决策）

Scenario: 启发式分类判定
  Given 一条普通只读命令
  When 启发式分类
  Then 判定为可放行且不触发审批（输出分类结果）

Scenario: 未信任操作不放行
  Given 一条不在显式规则白名单内的写操作
  When 权限管线评估
  Then 不被静默放行而进入审批（输出审批请求）

## Dependencies

- REQ-SHADOW-010

## Source Trace

- REQ-SHADOW-010 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-execpolicy.spec.md

## Open Questions

None.
