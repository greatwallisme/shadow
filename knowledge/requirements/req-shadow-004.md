---
kind: requirement
id: REQ-SHADOW-004
title: "冷启动性能"
liveness: auto
status: accepted
tags: [non_functional, performance]
---

## Problem

「极速」是核心差异化。冷启动到可交互的时间直接决定日常使用体感，必须小于 300ms。

## Requirements

[REQ-SHADOW-004] 冷启动到可交互 MUST 小于 300ms（基准：主流 M-series Mac / 同代 x86，测量协议见 PRD §13.1）。

## Scenarios

Scenario: 冷启动达标
  Given 基准环境与空项目目录
  When 从进程启动到 TUI 首帧可交互
  Then 输出耗时小于 300ms

## Dependencies

None.

## Source Trace

- doc/prd.md#section-13.1: 性能验收表（冷启动 < 300ms）
- doc/prd.md#section-16.1: 硬性指标

## Open Questions

None.
