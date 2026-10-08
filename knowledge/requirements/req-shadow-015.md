---
kind: requirement
id: REQ-SHADOW-015
title: "嵌套子代理"
liveness: auto
status: accepted
tags: [functional, subagent]
---

## Problem

主循环按需 spawn 嵌套子代理（独立上下文 / 受限权限 / 可指定 agent 定义），结果以 user 角色消息回主线；
并行扇出必须有界（2026-09-24 起随 208 批次交付，默认并发 4）。

分层说明：定义与优先级面落 shadow-agents，编排与有界扇出面落 shadow-core。

## Requirements

[REQ-SHADOW-015] 本需求为分组节点：定义面与编排面的规范性条款 SHOULD 分别经 REQ-SHADOW-015-DEF 与 REQ-SHADOW-015-RUN 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-015-DEF
- REQ-SHADOW-015-RUN

## Dependencies

None.

## Source Trace

- doc/prd.md#section-6.3: 嵌套子代理
- doc/prd.md#section-8.4: Agents（task 工具按名 spawn）
- /root/project/reference/codex (Thread 模型, cap 1000 tokens)
- specs/capabilities/shadow-core.spec.md#bounded-fanout: 2026-09-24 208 批次交付有界扇出（默认并发 4），
  原「MUST NOT 在 v1 提供并行扇出」条款随该事实变更修订（2026-10-08 M4 需求治理）

## Open Questions

None.
