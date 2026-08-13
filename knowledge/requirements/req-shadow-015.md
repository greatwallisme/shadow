---
kind: requirement
id: REQ-SHADOW-015
title: "嵌套子代理"
liveness: auto
status: proposed
tags: [functional, subagent]
---

## Problem

主循环按需 spawn 嵌套子代理（独立上下文 / 受限权限 / 可指定 agent 定义），结果以 user 角色消息回主线；
并行扇出不进 v1。

## Requirements

[REQ-SHADOW-015] shadow MUST 支持嵌套子代理，独立上下文、受限权限、可指定 agent 定义。

[REQ-SHADOW-015] 子代理结果 MUST 以 user 角色消息注入主线且 cap 1000 tokens。

[REQ-SHADOW-015] shadow MUST NOT 在 v1 提供并行子代理扇出。

## Scenarios

Scenario: 结果回主线且 cap
  Given 一个返回超长结果的子代理
  When 子代理完成
  Then 注入主线的结果以 user 消息呈现且 token 数不超过 1000（输出消息）

Scenario: 受限权限
  Given 一个受限权限的子代理定义
  When 子代理尝试执行危险操作
  Then 返回错误且操作被阻断

## Dependencies

None.

## Source Trace

- doc/prd.md#section-6.3: 嵌套子代理
- doc/prd.md#section-8.4: Agents（task 工具按名 spawn）
- /root/project/reference/codex (Thread 模型, cap 1000 tokens)

## Open Questions

None.
