---
kind: requirement
id: REQ-SHADOW-012-RELOAD
title: "扩展体系 热加载双触发面"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

扩展体系（REQ-SHADOW-012）按 capability 归属拆分的热加载面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-012-RELOAD] 扩展配置 MUST 支持 watch 文件监听与 /reload 双触发热加载，同一加载语义两触发面一致。

## Scenarios

Scenario: /reload 全量触达
  Given 一个运行中的会话
  When 用户执行 /reload
  Then 配置全量重载并产出报告（输出报告）

Scenario: watcher 自动应用
  Given 配置文件被外部修改
  When watcher 触发
  Then 非安全面变更自动应用且缓存归因正确（输出应用记录）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- REQ-SHADOW-012 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-config.spec.md

## Open Questions

None.
