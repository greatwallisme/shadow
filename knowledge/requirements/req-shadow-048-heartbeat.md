---
kind: requirement
id: REQ-SHADOW-048-HEARTBEAT
title: "心跳与超时注销"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

没有心跳时，已死的 client 会一直占着路由表，浏览器拿到的是挂起而不是 404。

## Requirements

[REQ-SHADOW-048-HEARTBEAT] shadow client MUST 定期发送心跳（默认 30 秒），relay 在 60 秒未收到心跳后 MUST 从路由表删除该条目，浏览器请求对应 ID 时返回 404。

## Scenarios

Scenario: 心跳超时注销
  Given a prerequisite holds
  When 60 秒未收到心跳
  Then relay 从路由表删除该条目，浏览器请求对应 ID 返回 404

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-loop`

## Open Questions

None.
