---
kind: requirement
id: REQ-SHADOW-048-LOCAL-DOWN
title: "本地不可用返回 502"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

挂起让运营者无法区分「慢」与「本地没起」。

## Requirements

[REQ-SHADOW-048-LOCAL-DOWN] 本地 shadow-server 不可用时，shadow client MUST 返回 502 Bad Gateway，浏览器收到明确错误而不是连接挂起。 ### 端口绑定

## Scenarios

Scenario: 本地 server 不可用
  Given a prerequisite holds
  When 本地 shadow-server 未启动
  Then 返回 502 Bad Gateway，而不是让连接挂起

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-forward`

## Open Questions

None.
