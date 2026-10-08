---
kind: requirement
id: REQ-SHADOW-015-RUN
title: "嵌套子代理 编排与有界扇出面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

子代理（REQ-SHADOW-015）按 capability 归属拆分的编排面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-015-RUN] 子代理结果 MUST 以 user 角色消息注入主线且 cap 1000 tokens。

[REQ-SHADOW-015-RUN] 并行扇出 MUST 有界：默认并发 4，结果按提交序回填且兄弟上下文隔离。

## Scenarios

Scenario: 结果回主线且 cap
  Given 一个返回超长结果的子代理
  When 子代理完成
  Then 注入主线的结果以 user 消息呈现且 token 数不超过 1000（输出消息）

Scenario: 有界扇出
  Given 一批超过并发上限的子代理任务
  When 主循环并行执行
  Then 并发峰值不超过 4 且结果按提交序回填（输出扇出并发峰值与回填序）

## Dependencies

- REQ-SHADOW-015

## Source Trace

- REQ-SHADOW-015 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-core.spec.md

## Open Questions

None.
