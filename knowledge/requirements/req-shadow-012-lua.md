---
kind: requirement
id: REQ-SHADOW-012-LUA
title: "扩展体系 Lua 沙箱与 stdlib 面"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

扩展体系（REQ-SHADOW-012）按 capability 归属拆分的 Lua 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-012-LUA] shadow MUST 提供 Lua 5.4 沙箱扩展与跨平台 stdlib（14 模块），同一脚本三平台行为一致。

## Scenarios

Scenario: 脚本跨平台一致
  Given 同一 Lua 扩展脚本
  When 在三平台语义下运行
  Then 行为一致（输出运行结果）

Scenario: 沙箱白名单
  Given 脚本访问 shadow.* API
  When 越出白名单
  Then 访问被拒绝（输出拒绝）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- REQ-SHADOW-012 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-lua.spec.md

## Open Questions

None.
