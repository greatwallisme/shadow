---
kind: requirement
id: REQ-SHADOW-012-CMD
title: "扩展体系 斜杠命令面"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

扩展体系（REQ-SHADOW-012）按 capability 归属拆分的斜杠命令面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-012-CMD] shadow MUST 提供斜杠命令系统：内建命令分发与命令校验；/experimental 扩展命令必须经路由面处理。

## Scenarios

Scenario: 内建命令分发
  Given 一个交互会话
  When 用户输入内建斜杠命令
  Then 命令被分发执行且产生可观测回执（输出命令回执）

Scenario: 扩展命令路由
  Given /experimental 命令
  When 提交
  Then 经路由面处理且门闩纪律生效（输出路由结果）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- REQ-SHADOW-012 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-commands.spec.md

## Open Questions

None.
