---
kind: requirement
id: REQ-SHADOW-012
title: "扩展体系"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

可扩展性是 shadow 的差异化支柱：Lua 沙箱扩展 + 跨平台 stdlib + skills + agents + 插件，
并支持 watch + /reload 双触发热加载。

分层说明：斜杠命令/lua/skills/agents/热加载各落对应 capability（见子需求）。

## Requirements

[REQ-SHADOW-012] 本需求为分组节点：斜杠命令、Lua 沙箱、skills、自定义 agent 与热加载的规范性条款 SHOULD 分别经 REQ-SHADOW-012-CMD、REQ-SHADOW-012-LUA、REQ-SHADOW-012-SKILL、REQ-SHADOW-012-AGENT 与 REQ-SHADOW-012-RELOAD 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-012-CMD
- REQ-SHADOW-012-LUA
- REQ-SHADOW-012-SKILL
- REQ-SHADOW-012-AGENT
- REQ-SHADOW-012-RELOAD
- REQ-SHADOW-012-FM

## Dependencies

- REQ-SHADOW-001

## Source Trace

- doc/prd.md#section-8: 扩展体系
- doc/prd.md#section-9.3: 热加载语义
- doc/prd.md#section-4.2: claude-code skills 增量注入

## Open Questions

None.
