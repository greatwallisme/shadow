---
kind: requirement
id: REQ-SHADOW-049-WS
title: "WebSocket 连接与 token 认证"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

本机也有其他进程；token 是不让任意本地进程读到编辑器的唯一闸门。

## Requirements

[REQ-SHADOW-049-WS] shadow CLI MUST 通过 `ws://127.0.0.1:<port>` 连接 IDE 扩展的 WebSocket server，握手时携带 HTTP 头 `x-shadow-ide-authorization: <authToken>`。扩展 MUST 校验 token，不匹配时 MUST 拒绝握手。传输 MUST 只绑 127.0.0.1，任何外部网络不可达。

## Scenarios

Scenario: 带正确 token 连接成功
  Given a prerequisite holds
  When CLI 用锁文件里的 token 握手
  Then 连接建立；token 不匹配时握手被拒绝

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-auth`

## Open Questions

None.
