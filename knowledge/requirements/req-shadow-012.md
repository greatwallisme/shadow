---
kind: requirement
id: REQ-SHADOW-012
title: "扩展体系"
liveness: auto
status: proposed
tags: [functional, extension]
---

## Problem

可扩展性是 shadow 的差异化支柱：Lua 沙箱扩展 + 跨平台 stdlib + skills + agents + 插件，
并支持 watch + /reload 双触发热加载。

## Requirements

[REQ-SHADOW-012] shadow MUST 提供 Lua 沙箱扩展 + 跨平台 stdlib + skills + agents + 插件。

[REQ-SHADOW-012] 扩展 MUST 支持 watch 文件监听与 /reload 双触发热加载。

[REQ-SHADOW-012] 同一 Lua 脚本 MUST 在三平台行为一致。

## Scenarios

Scenario: Lua 工具三平台一致
  Given 一个调用 shadow.fs 的 Lua 工具脚本
  When 在 linux / macOS / windows 三平台执行
  Then 输出结果一致且无需平台特定依赖

Scenario: 双触发热加载
  Given 一个运行中的会话
  When 修改 skill 文件并触发 watch 或 /reload
  Then 变更生效且输出变更摘要

Scenario: 进行中工作不打断
  Given 一个运行中的子代理
  When 热加载 agent 定义
  Then 子代理按旧定义跑完，下次 spawn 输出新定义行为

## Dependencies

- REQ-SHADOW-001

## Source Trace

- doc/prd.md#section-8: 扩展体系
- doc/prd.md#section-9.3: 热加载语义
- doc/prd.md#section-4.2: claude-code skills 增量注入

## Open Questions

None.
