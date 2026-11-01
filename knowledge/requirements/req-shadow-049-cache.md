---
kind: requirement
id: REQ-SHADOW-049-CACHE
title: "最近选区缓存与提交时读取"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

只留最新一条而非流水账，是因为注入点只有提交那一刻。

## Requirements

[REQ-SHADOW-049-CACHE] shadow CLI 收到 selection_changed MUST 覆盖缓存中的最近一次选区。每次用户提交 prompt 时 MUST 读取当前缓存值注入上下文，不是收到通知时立即注入。 ### prompt 上下文注入

## Scenarios

Scenario: 最新一条覆盖历史
  Given a prerequisite holds
  When 连续收到多条通知
  Then 缓存只保留最新一条；提交时读取缓存而不在收到时立即注入

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-notify`

## Open Questions

None.
