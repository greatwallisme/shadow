---
kind: requirement
id: REQ-SHADOW-012-AGENT
title: "扩展体系 自定义 agent 面"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

扩展体系（REQ-SHADOW-012）按 capability 归属拆分的自定义 agent 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-012-AGENT] shadow MUST 支持自定义 agent 定义（frontmatter 元数据 + 优先级解析）。

## Scenarios

Scenario: agent 定义加载
  Given 一个自定义 agent 定义文件
  When task 工具按名 spawn
  Then 定义生效且受限权限继承（输出生成记录）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- REQ-SHADOW-012 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-agents.spec.md

## Open Questions

None.
