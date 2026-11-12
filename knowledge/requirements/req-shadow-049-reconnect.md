---
kind: requirement
id: REQ-SHADOW-049-RECONNECT
title: "断开清缓存与 /ide 重连"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

保留陈旧选区会把用户早已不看的代码当作当前上下文注入。

## Requirements

[REQ-SHADOW-049-RECONNECT] WebSocket 断开时 shadow CLI MUST 清除缓存的选区信息，输入栏 pill 随缓存清空而消失（REQ-SHADOW-049-STATUS：页脚不承载 IDE 状态），不中断会话。用户执行裸 `/ide` 时 MUST 重新尝试连接。

## Scenarios

Scenario: 连接断开时清除缓存
  Given a prerequisite holds
  When WebSocket 断开
  Then 缓存选区被清除、输入栏 pill 消失、会话不中断；裸 `/ide` 重新尝试连接

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-notify`

## Open Questions

None.
