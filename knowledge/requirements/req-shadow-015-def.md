---
kind: requirement
id: REQ-SHADOW-015-DEF
title: "嵌套子代理 定义与优先级面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

子代理（REQ-SHADOW-015）按 capability 归属拆分的定义面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-015-DEF] shadow MUST 支持子代理定义：独立上下文、受限权限、可指定 agent 定义与优先级。

## Scenarios

Scenario: 受限权限
  Given 一个受限权限的子代理定义
  When 子代理尝试执行危险操作
  Then 返回错误且操作被阻断

## Dependencies

- REQ-SHADOW-015

## Source Trace

- REQ-SHADOW-015 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-agents.spec.md

## Open Questions

None.
