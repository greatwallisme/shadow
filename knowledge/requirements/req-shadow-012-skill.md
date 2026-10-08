---
kind: requirement
id: REQ-SHADOW-012-SKILL
title: "扩展体系 skills 面"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

扩展体系（REQ-SHADOW-012）按 capability 归属拆分的 skills 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-012-SKILL] shadow MUST 发现并加载 SKILL.md 技能，清单快照与门控纪律生效。

## Scenarios

Scenario: 技能发现与门控
  Given 一个含 SKILL.md 的项目
  When 会话启动
  Then 技能被发现且按门控注入（输出技能清单）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- REQ-SHADOW-012 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-skills.spec.md

## Open Questions

None.
