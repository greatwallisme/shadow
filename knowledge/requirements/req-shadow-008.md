---
kind: requirement
id: REQ-SHADOW-008
title: "上下文与缓存纪律"
liveness: auto
status: accepted
tags: [functional, cache]
---

## Problem

高命中率靠字节稳定的前缀纪律而非缓存技巧。必须落实：冻结系统提示、工具表字节稳定、消息不可变、可变旗标门闩，
以及缓存友好的压缩。

## Requirements

[REQ-SHADOW-008] shadow MUST 落实前缀稳定性纪律：系统提示会话内冻结、工具表字节稳定、消息不可变、可变旗标门闩。

[REQ-SHADOW-008] 跨轮 wire 前缀字节 MUST 保持一致。

## Scenarios

Scenario: 跨轮前缀字节一致
  Given 一个活动会话
  When 连续三轮请求
  Then 每轮请求输出 wire 前缀字节逐一一致

Scenario: 门闩翻转被锁定
  Given 会话内一个可变旗标（如功能开关）
  When 首次确定后试图翻转
  Then 请求字节输出保持不变，直至门闩表重置（/clear 触发；/compact 保留不清——190 决策、005 同口径）

Scenario: 系统提示变更触发前缀重建
  Given 工具集发生变更
  When 检查下一轮请求系统提示字节
  Then 前缀按新工具集重建且全链缓存 miss 归因可诊断（输出归因信息）

## Dependencies

- REQ-SHADOW-007

## Source Trace

- doc/prd.md#section-7.1: 前缀稳定性纪律
- doc/prd.md#section-4.1: pi 系统提示冻结
- doc/prd.md#section-4.2: claude-code 门闩机制

## Open Questions

None.
