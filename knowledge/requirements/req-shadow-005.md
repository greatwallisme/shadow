---
kind: requirement
id: REQ-SHADOW-005
title: "内存占用"
liveness: auto
status: proposed
tags: [non_functional, performance]
---

## Problem

「轻量」是核心差异化。空闲内存占用必须低于 80MB，才能与 claude-code 等重实现形成区隔。

## Requirements

[REQ-SHADOW-005] 空闲会话内存占用 MUST 小于 80MB（测量协议见 PRD §13.1）。

## Scenarios

Scenario: 空闲内存达标
  Given 一个空闲会话
  When 按 /proc 或 ps 口径测量 RSS
  Then 输出 RSS 小于 80MB

## Dependencies

None.

## Source Trace

- doc/prd.md#section-13.1: 性能验收表（空闲内存 < 80MB）
- doc/prd.md#section-16.1: 硬性指标

## Open Questions

None.
