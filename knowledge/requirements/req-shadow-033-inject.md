---
kind: requirement
id: REQ-SHADOW-033-INJECT
title: "排队输入与转向注入 steering 注入面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

排队输入与转向注入（REQ-SHADOW-033）按 capability 归属拆分的注入面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-033-INJECT] 排队输入 MUST 支持转向注入：作为 steering 消息注入当前回合；注入去重且不破坏缓存前缀纪律。

## Scenarios

Scenario: 注入不破缓存
  Given 一次 steering 注入
  When 下一轮请求发出
  Then wire 前缀字节保持稳定（输出前缀指纹）

## Dependencies

- REQ-SHADOW-033

## Source Trace

- REQ-SHADOW-033 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-core.spec.md

## Open Questions

None.
