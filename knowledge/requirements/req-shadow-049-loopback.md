---
kind: requirement
id: REQ-SHADOW-049-LOOPBACK
title: "只绑 loopback"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

编辑器内容暴露到局域网只需要一次绑定错误。

## Requirements

[REQ-SHADOW-049-LOOPBACK] WebSocket server MUST 绑 127.0.0.1，绑 0.0.0.0 MUST 被拒绝。shadow CLI MUST NOT 尝试连接非 loopback 地址的锁文件。

## Scenarios

Scenario: 绑定地址
  Given a prerequisite holds
  When 扩展启动 WebSocket server
  Then 只绑 127.0.0.1；绑 0.0.0.0 被拒绝；CLI 不连接非 loopback 的锁文件

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-auth`

## Open Questions

None.
